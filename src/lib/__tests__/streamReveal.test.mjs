// Tests for src/lib/streamReveal.ts (streaming reveal pacing + fade chunks)
// Run: node --test src/lib/__tests__/streamReveal.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  revealStep, revealCadenceMs, nextShown, nextReveal, newPace, noteArrival, paceStep,
  trackGrowth, liveChunks, chunkOpacity, fadeSegments, blockOpacity,
  REVEAL_SHARE, TEXT_FADE_MS, CHUNK_LIFE_MS, BLOCK_FADE_MS, MAX_LAG_MS, PACE_GAP_MS,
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

// ── Rate-aware pacing ────────────────────────────────────────────────────────

const FRAME = 1000 / 60

/**
 * Drive the reveal as StreamText does, at 60 Hz until `untilMs`, with text
 * arriving as `arrivals` ([atMs, chars]). Returns each frame's step and the
 * backlog left before it.
 */
function simulate(arrivals, untilMs) {
  let len = 0
  let shown = 0
  let lastReveal = 0
  let pace = newPace()
  let next = 0
  const frames = []
  for (let now = FRAME; now <= untilMs; now += FRAME) {
    while (next < arrivals.length && arrivals[next][0] <= now) {
      len += arrivals[next][1]
      pace = noteArrival(pace, arrivals[next][1], arrivals[next][0])
      next++
    }
    const before = len - shown
    if (before > 0) {
      const r = nextReveal(shown, len, lastReveal, now, false, pace)
      pace = { ...pace, carry: r.carry }
      if (r.shown !== shown) lastReveal = now
      frames.push({ now, step: r.shown - shown, hidden: before })
      shown = r.shown
    } else {
      lastReveal = 0
      pace = { ...pace, carry: 0 }
      frames.push({ now, step: 0, hidden: 0 })
    }
  }
  return { frames, shown, len }
}

const every = (ms, chars, count, from = 0) =>
  Array.from({ length: count }, (_, i) => [from + (i + 1) * ms, chars])

test('noteArrival: learns the speed and the interval from the second arrival', () => {
  let p = noteArrival(newPace(), 10, 100)
  assert.equal(p.rate, 0)
  p = noteArrival(p, 10, 200)
  assert.equal(p.rate, 0.1)
  assert.equal(p.interval, 100)
  // A long pause is not the streaming speed.
  const paused = noteArrival(p, 50, 200 + PACE_GAP_MS + 1)
  assert.equal(paused.rate, 0.1)
  // Same-frame arrivals are measured together with the next one.
  const same = noteArrival(p, 5, 202)
  assert.equal(same.rate, 0.1)
  assert.equal(same.pending, 5)
  assert.equal(noteArrival(same, 5, 300).pending, 0)
})

test('paceStep: slow streams step less than a char a frame, without losing any', () => {
  const pace = { ...newPace(), rate: 0.02, interval: 200, last: 1 }
  let carry = 0
  let total = 0
  for (let i = 0; i < 60; i++) {
    const r = paceStep(1000, FRAME, { ...pace, carry })
    carry = r.carry
    total += r.step
  }
  // 1 s at 0.02 chars/ms ≈ 20 chars, but a 1000-char backlog drains faster.
  assert.ok(total >= 20)
  assert.equal(paceStep(0, FRAME, pace).step, 0)
})

test('pacing: steady input reveals near-constant steps', () => {
  // 5 chars every 50 ms (100 chars/s).
  const { frames } = simulate(every(50, 5, 60), 3000)
  const steady = frames.filter((f) => f.now > 500 && f.now < 2900).map((f) => f.step)
  assert.ok(Math.max(...steady) - Math.min(...steady) <= 2, `steps ${[...new Set(steady)]}`)
  const mean = steady.reduce((a, b) => a + b, 0) / steady.length
  assert.ok(Math.abs(mean - 100 / 60) < 0.3, `mean ${mean}`)
})

test('pacing: bursty input (40 chars every 300 ms) keeps moving while text waits', () => {
  const { frames } = simulate(every(300, 40, 12), 3800)
  let run = 0
  let worst = 0
  for (const f of frames.filter((x) => x.now > 700)) {
    run = f.hidden > 0 && f.step === 0 ? run + 1 : 0
    worst = Math.max(worst, run)
  }
  assert.ok(worst <= 1, `${worst} frames in a row without progress`)
  // And it doesn't dump each burst at once: no frame reveals most of one.
  const biggest = Math.max(...frames.filter((x) => x.now > 700).map((f) => f.step))
  assert.ok(biggest <= 8, `biggest step ${biggest}`)
})

test('pacing: never trails the text by more than about MAX_LAG_MS', () => {
  // The speed jumps tenfold: the backlog drains within the lag cap.
  const arrivals = [...every(50, 5, 20), ...every(50, 50, 20, 1000)]
  const { frames } = simulate(arrivals, 2600)
  const tail = frames.filter((f) => f.now > 2000 + MAX_LAG_MS + 100)
  assert.ok(tail.every((f) => f.hidden === 0), 'caught up after the stream ended')
  // While it streams fast, the backlog stays below ~MAX_LAG_MS of text.
  const fast = frames.filter((f) => f.now > 1300 && f.now <= 2000)
  assert.ok(fast.every((f) => f.hidden <= (50 / 50) * MAX_LAG_MS + 50), `max ${Math.max(...fast.map((f) => f.hidden))}`)
})

test('pacing: the end of a stream settles', () => {
  const { frames, shown, len } = simulate(every(100, 30, 10), 1000 + MAX_LAG_MS + 200)
  assert.equal(shown, len)
  assert.equal(frames.at(-1).hidden, 0)
})

test('nextReveal: without a pace it is nextShown', () => {
  assert.equal(nextReveal(0, 100, 0, 1000, false).shown, nextShown(0, 100, 0, 1000, false))
  assert.deepEqual(nextReveal(10, 500, 1000, 1001, true, newPace()), { shown: 500, carry: 0 })
})
