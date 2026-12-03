// Unit tests for lib/appearanceSchedule.ts
// Run: node --test src/lib/__tests__/appearanceSchedule.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  parseSchedule,
  serializeSchedule,
  activeSlot,
  slotAt,
  nextBoundary,
} from '../appearanceSchedule.ts'
import { DEFAULT_SCHEDULE } from '../appearanceContract.ts'

// parseSchedule tests
test('parseSchedule: JSON string input', () => {
  const json = JSON.stringify([
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ])
  const result = parseSchedule(json)
  assert.equal(result.length, 2)
  assert.equal(result[0].start, '07:00')
  assert.equal(result[0].mode, 'light')
})

test('parseSchedule: array input', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
  ]
  const result = parseSchedule(slots)
  assert.equal(result.length, 1)
  assert.equal(result[0].start, '07:00')
})

test('parseSchedule: normalize time "7:5" → "07:05"', () => {
  const result = parseSchedule([
    { start: '7:5', mode: 'light', tone: 'cool', softness: 0 },
  ])
  assert.equal(result[0].start, '07:05')
})

test('parseSchedule: normalize time "23:59"', () => {
  const result = parseSchedule([
    { start: '23:59', mode: 'light', tone: 'cool', softness: 0 },
  ])
  assert.equal(result[0].start, '23:59')
})

test('parseSchedule: invalid time rejected', () => {
  const result = parseSchedule([
    { start: '24:00', mode: 'light', tone: 'cool', softness: 0 },
    { start: '12:60', mode: 'light', tone: 'neutral', softness: 0 },
    { start: 'invalid', mode: 'light', tone: 'neutral', softness: 0 },
  ])
  assert.deepEqual(result, DEFAULT_SCHEDULE)
})

test('parseSchedule: invalid time format "12.00" rejected', () => {
  const result = parseSchedule([
    { start: '12.00', mode: 'light', tone: 'cool', softness: 0 },
  ])
  assert.deepEqual(result, DEFAULT_SCHEDULE)
})

test('parseSchedule: mode defaults to light if invalid', () => {
  const result = parseSchedule([
    { start: '07:00', mode: 'invalid', tone: 'cool', softness: 0 },
  ])
  assert.equal(result[0].mode, 'light')
})

test('parseSchedule: mode accepts dark', () => {
  const result = parseSchedule([
    { start: '07:00', mode: 'dark', tone: 'cool', softness: 0 },
  ])
  assert.equal(result[0].mode, 'dark')
})

test('parseSchedule: normalize tone via normalizeTone', () => {
  const result = parseSchedule([
    { start: '07:00', mode: 'light', tone: 'invalid', softness: 0 },
  ])
  assert.equal(result[0].tone, 'neutral')
})

test('parseSchedule: normalize softness via normalizeSoftness', () => {
  const result = parseSchedule([
    { start: '07:00', mode: 'light', tone: 'cool', softness: 'invalid' },
  ])
  assert.equal(result[0].softness, 0)
})

test('parseSchedule: drop duplicate start times (keep first)', () => {
  const result = parseSchedule([
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '07:00', mode: 'dark', tone: 'paper', softness: 1 },
  ])
  assert.equal(result.length, 1)
  assert.equal(result[0].mode, 'light')
})

test('parseSchedule: sorted by start time', () => {
  const result = parseSchedule([
    { start: '20:00', mode: 'dark', tone: 'paper', softness: 1 },
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ])
  assert.equal(result[0].start, '07:00')
  assert.equal(result[1].start, '12:00')
  assert.equal(result[2].start, '20:00')
})

test('parseSchedule: cap at 6 slots', () => {
  const slots = []
  for (let i = 0; i < 10; i++) {
    const h = i * 2
    slots.push({
      start: `${String(h).padStart(2, '0')}:00`,
      mode: 'light',
      tone: 'neutral',
      softness: 0,
    })
  }
  const result = parseSchedule(slots)
  assert.equal(result.length, 6)
})

test('parseSchedule: empty input returns DEFAULT_SCHEDULE', () => {
  assert.deepEqual(parseSchedule([]), DEFAULT_SCHEDULE)
  assert.deepEqual(parseSchedule(null), DEFAULT_SCHEDULE)
  assert.deepEqual(parseSchedule(undefined), DEFAULT_SCHEDULE)
  assert.deepEqual(parseSchedule(''), DEFAULT_SCHEDULE)
  assert.deepEqual(parseSchedule('{}'), DEFAULT_SCHEDULE)
})

test('parseSchedule: invalid JSON returns DEFAULT_SCHEDULE', () => {
  assert.deepEqual(parseSchedule('{invalid}'), DEFAULT_SCHEDULE)
  assert.deepEqual(parseSchedule('not json'), DEFAULT_SCHEDULE)
})

test('parseSchedule: non-object items skipped', () => {
  const result = parseSchedule([
    null,
    undefined,
    'string',
    42,
    { start: '07:00', mode: 'light', tone: 'cool', softness: 0 },
  ])
  assert.equal(result.length, 1)
  assert.equal(result[0].start, '07:00')
})

test('parseSchedule: missing required fields uses defaults', () => {
  const result = parseSchedule([
    { start: '07:00' },
  ])
  assert.equal(result[0].start, '07:00')
  assert.equal(result[0].mode, 'light')
  assert.equal(result[0].tone, 'neutral')
  assert.equal(result[0].softness, 0)
})

test('parseSchedule: never throws', () => {
  assert.doesNotThrow(() => parseSchedule('definitely not json'))
  assert.doesNotThrow(() => parseSchedule({ circular: null }))
  assert.doesNotThrow(() => parseSchedule(Symbol('test')))
})

// serializeSchedule tests
test('serializeSchedule: JSON string roundtrip', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '20:00', mode: 'dark', tone: 'paper', softness: 1 },
  ]
  const json = serializeSchedule(slots)
  const reparsed = JSON.parse(json)
  assert.deepEqual(reparsed, slots)
})

test('serializeSchedule: empty array', () => {
  const json = serializeSchedule([])
  assert.equal(json, '[]')
})

// activeSlot tests
test('activeSlot: returns active slot at exact boundary minute', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(12, 0, 0, 0)
  const slot = activeSlot(slots, now)
  assert.equal(slot.start, '12:00')
})

test('activeSlot: returns active slot before next boundary', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(11, 59, 59, 0)
  const slot = activeSlot(slots, now)
  assert.equal(slot.start, '07:00')
})

test('activeSlot: wraps past midnight to last slot', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(3, 0, 0, 0)
  const slot = activeSlot(slots, now)
  assert.equal(slot.start, '12:00')
})

test('activeSlot: single slot always returns that slot', () => {
  const slots = [
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(3, 0, 0, 0)
  const slot = activeSlot(slots, now)
  assert.equal(slot.start, '12:00')
  now.setHours(15, 30, 0, 0)
  assert.equal(activeSlot(slots, now).start, '12:00')
})

test('activeSlot: empty slots returns DEFAULT_SCHEDULE first slot', () => {
  const now = new Date()
  const slot = activeSlot([], now)
  assert.equal(slot.start, DEFAULT_SCHEDULE[0].start)
})

test('activeSlot: picks latest slot <= now for multiple slots', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
    { start: '17:00', mode: 'light', tone: 'paper', softness: 1 },
    { start: '20:00', mode: 'dark', tone: 'paper', softness: 1 },
  ]
  const now = new Date()
  now.setHours(18, 30, 0, 0)
  const slot = activeSlot(slots, now)
  assert.equal(slot.start, '17:00')
})

// nextBoundary tests
test('nextBoundary: finds next slot strictly after now', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(10, 30, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 12)
  assert.equal(boundary.getMinutes(), 0)
  assert.equal(boundary.getSeconds(), 0)
  assert.equal(boundary.getMilliseconds(), 0)
})

test('nextBoundary: returns tomorrow first slot if no slot after now', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(20, 0, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 7)
  assert.equal(boundary.getMinutes(), 0)
  assert.equal(boundary.getDate(), now.getDate() + 1 > 31 ? 1 : now.getDate() + 1)
})

test('nextBoundary: single slot returns today if time is later', () => {
  const slots = [
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(10, 0, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 12)
  assert.equal(boundary.getMinutes(), 0)
  assert.equal(boundary.getDate(), now.getDate())
})

test('nextBoundary: single slot returns tomorrow if time already passed', () => {
  const slots = [
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(15, 0, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 12)
  assert.equal(boundary.getMinutes(), 0)
  assert.equal(boundary.getDate() !== now.getDate(), true)
})

test('nextBoundary: midnight wrap', () => {
  const slots = [
    { start: '06:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '22:00', mode: 'dark', tone: 'paper', softness: 1 },
  ]
  const now = new Date()
  now.setHours(23, 30, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 6)
  assert.equal(boundary.getMinutes(), 0)
  assert.equal(boundary.getDate() !== now.getDate(), true)
})

test('nextBoundary: exact boundary minute (start time counts as new slot)', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(12, 0, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 7)
  assert.equal(boundary.getDate() !== now.getDate(), true)
})

test('nextBoundary: empty slots returns in one hour', () => {
  const now = new Date()
  const boundary = nextBoundary([], now)
  assert.equal(boundary.getTime() - now.getTime(), 60 * 60 * 1000)
})

test('nextBoundary: DST-agnostic (uses local Date constructors)', () => {
  const slots = [
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  ]
  const now = new Date()
  now.setHours(10, 0, 0, 0)
  const boundary = nextBoundary(slots, now)
  // Should use local time, not UTC
  assert.equal(boundary.getHours(), 12)
  assert.equal(boundary.getMinutes(), 0)
})

test('nextBoundary: unsorted input (should still work because parseSchedule sorts)', () => {
  const slots = [
    { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
  ]
  const now = new Date()
  now.setHours(10, 0, 0, 0)
  const boundary = nextBoundary(slots, now)
  assert.equal(boundary.getHours(), 12)
})

test('slotAt: wraps past midnight and ignores order', () => {
  const at = (h, m) => new Date(2026, 0, 15, h, m)
  const sorted = [{ start: '07:00' }, { start: '12:00' }, { start: '20:00' }]
  const unsorted = [{ start: '20:00' }, { start: '07:00' }, { start: '12:00' }]
  for (const slots of [sorted, unsorted]) {
    assert.equal(slotAt(slots, at(0, 30)).start, '20:00')
    assert.equal(slotAt(slots, at(6, 59)).start, '20:00')
    assert.equal(slotAt(slots, at(7, 0)).start, '07:00')
    assert.equal(slotAt(slots, at(12, 30)).start, '12:00')
    assert.equal(slotAt(slots, at(23, 59)).start, '20:00')
  }
  assert.equal(slotAt([], at(9, 0)), undefined)
})

test('activeSlot: unsorted schedule picks by time', () => {
  const slots = [
    { start: '20:00', mode: 'dark', tone: 'paper', softness: 1 },
    { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
  ]
  assert.equal(activeSlot(slots, new Date(2026, 0, 15, 0, 30)).start, '20:00')
  assert.equal(activeSlot(slots, new Date(2026, 0, 15, 7, 0)).start, '07:00')
})
