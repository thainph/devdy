// Tests for src/lib/streamReveal.ts (streaming reveal pacing + fade chunks)
// Run: node --test src/lib/__tests__/streamReveal.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  revealStep, revealCadenceMs, nextShown, trackGrowth, liveChunks, chunkOpacity, fadeSegments, blockOpacity,
  REVEAL_SHARE, TEXT_FADE_MS, CHUNK_LIFE_MS, BLOCK_FADE_MS,
} from '../streamReveal.ts'

test('revealStep: nothing hidden reveals nothing', () => {
  assert.equal(revealStep(0, 16), 0)
  assert.equal(revealStep(-3, 16), 0)
})

test('revealStep: always at least one char while any is hidden', () => {
  assert.equal(revealStep(1, 16), 1)
  assert.equal(revealStep(2, 0.01), 1)
})

test('revealStep: one 60 Hz frame reveals the share of what is hidden', () => {
  assert.equal(revealStep(1000, 1000 / 60), Math.ceil(1000 * REVEAL_SHARE))
})

test('revealStep: a longer gap reveals more, never more than hidden', () => {
  const one = revealStep(1000, 1000 / 60)
  const three = revealStep(1000, 50)
  assert.ok(three > one)
  assert.ok(revealStep(10, 10_000) <= 10)
})

test('revealStep: a stalled tab is clamped instead of dumping everything', () => {
  assert.ok(revealStep(100_000, 60_000) < 100_000)
  assert.equal(revealStep(100_000, 60_000), revealStep(100_000, 100))
})

test('revealStep: the hidden text drains geometrically (catches up within ~1s)', () => {
  let hidden = 2000
  let frames = 0
  while (hidden > 0 && frames < 1000) {
    hidden -= revealStep(hidden, 1000 / 60)
    frames++
  }
  assert.equal(hidden, 0)
  assert.ok(frames < 60, `took ${frames} frames`)
})

test('revealCadenceMs: every frame up to 10k chars, coarser beyond', () => {
  assert.equal(revealCadenceMs(0), 0)
  assert.equal(revealCadenceMs(10_000), 0)
  assert.equal(revealCadenceMs(10_001), 50)
  assert.equal(revealCadenceMs(30_000), 50)
  assert.equal(revealCadenceMs(30_001), 100)
})

test('trackGrowth: growth opens a chunk at the old end', () => {
  assert.deepEqual(trackGrowth([], 10, 25, 100), [{ start: 10, t: 100 }])
})

test('trackGrowth: no growth keeps the chunks as they are', () => {
  const chunks = [{ start: 3, t: 1 }]
  assert.equal(trackGrowth(chunks, 10, 10, 100), chunks)
})

test('trackGrowth: a shrink drops chunks past the new end', () => {
  const chunks = [{ start: 3, t: 1 }, { start: 12, t: 2 }]
  assert.deepEqual(trackGrowth(chunks, 15, 10, 100), [{ start: 3, t: 1 }])
})

test('liveChunks: chunks expire after their life', () => {
  const chunks = [{ start: 0, t: 0 }, { start: 5, t: 200 }]
  assert.deepEqual(liveChunks(chunks, CHUNK_LIFE_MS), [{ start: 5, t: 200 }])
})

test('chunkOpacity: rises from 0 to 1 over the fade', () => {
  const c = { start: 0, t: 100 }
  assert.equal(chunkOpacity(c, 100), 0)
  assert.equal(chunkOpacity(c, 100 + TEXT_FADE_MS / 2), 0.5)
  assert.equal(chunkOpacity(c, 100 + TEXT_FADE_MS * 2), 1)
})

test('fadeSegments: each chunk runs to the next one, faded-in chunks are skipped', () => {
  const chunks = [{ start: 10, t: 0 }, { start: 0, t: -1000 }, { start: 20, t: 110 }]
  const segs = fadeSegments(chunks, 30, 110)
  assert.deepEqual(segs, [
    { start: 10, end: 20, opacity: 0.5 },
    { start: 20, end: 30, opacity: 0 },
  ])
})

test('fadeSegments: ranges are clamped to the text', () => {
  assert.deepEqual(fadeSegments([{ start: 40, t: 0 }], 30, 0), [])
  assert.deepEqual(fadeSegments([{ start: 5, t: 0 }], 8, 0), [{ start: 5, end: 8, opacity: 0 }])
})

test('blockOpacity: fades in, then null once fully in', () => {
  assert.equal(blockOpacity(0, 0), 0)
  assert.equal(blockOpacity(0, BLOCK_FADE_MS / 2), 0.5)
  assert.equal(blockOpacity(0, BLOCK_FADE_MS), null)
})

test('nextShown: a new burst reveals at once, then steps by the share', () => {
  const first = nextShown(0, 100, 0, 1000, false)
  assert.ok(first >= 1 && first < 100)
  assert.equal(nextShown(100, 100, 990, 1000, false), 100)
})

test('nextShown: a long message waits for its cadence between reveals', () => {
  const len = 20_000 // cadence 50 ms
  assert.equal(nextShown(19_000, len, 1000, 1020, false), 19_000)
  assert.ok(nextShown(19_000, len, 1000, 1060, false) > 19_000)
  // A new burst (no reveal since catching up) is never held back.
  assert.ok(nextShown(19_000, len, 0, 1020, false) > 19_000)
})

test('nextShown: reduced motion shows everything, still at the cadence', () => {
  assert.equal(nextShown(10, 500, 1000, 1001, true), 500)
  const len = 40_000 // cadence 100 ms
  assert.equal(nextShown(39_000, len, 1000, 1050, true), 39_000)
  assert.equal(nextShown(39_000, len, 1000, 1100, true), len)
  assert.equal(nextShown(39_000, len, 0, 1050, true), len)
})
