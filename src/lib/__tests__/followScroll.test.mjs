// Tests for src/lib/followScroll.ts (pure state machine)
// Run: node --test src/lib/__tests__/followScroll.test.mjs
//
// The state machine only deals with EVENTS, not DOM state.
// Detecting when to dispatch 'user-scroll-up' is the composable's job:
//   • wheel deltaY < 0 → fires immediately before scrollTop moves
//   • touchmove downward → fires before the browser scrolls
//   • scroll event fallback: scrollTop DECREASED vs last-known AND scrollHeight
//     did NOT shrink → covers scrollbar drag, keyboard (PageUp etc.), any path
//     not caught by wheel/touch
//   • explicit onUserScrollUp() calls from jumpToHistoryOffset / showToolInChat
// Programmatic follow scrolls (scrollTop = scrollHeight) always INCREASE scrollTop
// so the decrease check never fires for them.
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { transition, isUserScrollUp, isUserDrivenScroll, isScrollKey, USER_INPUT_WINDOW_MS } from '../followScroll.ts'

// ── send ──────────────────────────────────────────────────────────────────────

test('send: off → following', () => {
  assert.equal(transition('off', 'send'), 'following')
})

test('send: following → following (idempotent)', () => {
  assert.equal(transition('following', 'send'), 'following')
})

// ── latest-click ──────────────────────────────────────────────────────────────

test('latest-click: off → following', () => {
  assert.equal(transition('off', 'latest-click'), 'following')
})

test('latest-click: following → following (idempotent)', () => {
  assert.equal(transition('following', 'latest-click'), 'following')
})

// ── user-scroll-up ────────────────────────────────────────────────────────────

test('user-scroll-up: following → off', () => {
  assert.equal(transition('following', 'user-scroll-up'), 'off')
})

test('user-scroll-up: off → off (idempotent)', () => {
  assert.equal(transition('off', 'user-scroll-up'), 'off')
})

// ── switch-run ────────────────────────────────────────────────────────────────

test('switch-run: following → off', () => {
  assert.equal(transition('following', 'switch-run'), 'off')
})

test('switch-run: off → off (idempotent)', () => {
  assert.equal(transition('off', 'switch-run'), 'off')
})

// ── round-trips ───────────────────────────────────────────────────────────────

test('round-trip: send → user-scroll-up → latest-click → switch-run', () => {
  let s = 'off'
  s = transition(s, 'send');           assert.equal(s, 'following')
  s = transition(s, 'user-scroll-up'); assert.equal(s, 'off')
  s = transition(s, 'latest-click');   assert.equal(s, 'following')
  s = transition(s, 'switch-run');     assert.equal(s, 'off')
})

// ── isUserScrollUp ────────────────────────────────────────────────────────────
// dist = scrollHeight - scrollTop - clientHeight (distance to the bottom).
// After a programmatic scrollToBottom() the distance is ≈ 0, so the threshold
// is compared against the ABSOLUTE current distance, not a per-frame delta.
// This lets slow scrolling (e.g. 1 px per frame) accumulate across frames.

test('isUserScrollUp: composer shrinks while at bottom → false (the main bug)', () => {
  // Before send: at bottom. dist = 600 - 500 - 100 = 0.
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 }
  // Composer textarea cleared → clientHeight of scroll container grows by 50.
  // Browser clamps scrollTop: max = scrollHeight - clientHeight = 600 - 150 = 450.
  // dist = 600 - 450 - 150 = 0 (unchanged).
  const next = { scrollTop: 450, scrollHeight: 600, clientHeight: 150 }
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: content grows while following (baseline already at new bottom) → false', () => {
  // scrollToBottom() updated lastMetrics to the new bottom after content grew.
  // The scroll check then sees the same-bottom metrics.
  const prev = { scrollTop: 600, scrollHeight: 700, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 600, scrollHeight: 700, clientHeight: 100 } // dist = 0
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: user drags scrollbar up 30 px → true', () => {
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 470, scrollHeight: 600, clientHeight: 100 } // dist = 30
  assert.equal(isUserScrollUp(prev, next), true)
})

test('isUserScrollUp: content collapses (scrollHeight shrinks, scrollTop clamped) → false', () => {
  // A card closes: scrollHeight drops from 600 to 400.
  // Browser clamps scrollTop to max = 400 - 100 = 300. dist = 0.
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 300, scrollHeight: 400, clientHeight: 100 } // dist = 0
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: window/pane shrinks (clientHeight decreases) while at bottom → false', () => {
  // clientHeight shrinks from 100 to 50 (viewport got smaller).
  // scrollTop doesn't decrease (max scrollTop increased), so condition 1 fails.
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 500, scrollHeight: 600, clientHeight: 50 }  // dist = 50
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: absolute dist ≤ 2 px → false (noise floor)', () => {
  // Even if scrollTop decreased, a dist of only 2 px is treated as noise.
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0 (at bottom)
  const next = { scrollTop: 498, scrollHeight: 600, clientHeight: 100 } // dist = 2 (strict >, so false)
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: absolute dist > 2 px → true (genuine scroll)', () => {
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 497, scrollHeight: 600, clientHeight: 100 } // dist = 3
  assert.equal(isUserScrollUp(prev, next), true)
})

test('isUserScrollUp: slow scroll 1 px/frame × 10 frames → fires before frame 10', () => {
  // Simulates the composable updating lastMetrics after each rAF.
  // The old delta-based check would swallow each 1 px increment;
  // the absolute-dist check accumulates: frame 3 opens dist = 3 > 2 → dispatch.
  let metrics = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // at bottom, dist = 0
  let firedAt = -1
  for (let frame = 0; frame < 10; frame++) {
    const next = { ...metrics, scrollTop: metrics.scrollTop - 1 }
    if (isUserScrollUp(metrics, next)) { firedAt = frame; break }
    metrics = next
  }
  assert.ok(firedAt >= 0, 'should have fired before 10 frames')
  assert.ok(firedAt < 10, `fired at frame ${firedAt}`)
})

// ── reached-bottom ────────────────────────────────────────────────────────────

test('reached-bottom: off → following (restores sticky after user scrolls back)', () => {
  assert.equal(transition('off', 'reached-bottom'), 'following')
})

test('reached-bottom: following → following (idempotent)', () => {
  assert.equal(transition('following', 'reached-bottom'), 'following')
})

test('round-trip: send → user-scroll-up → reached-bottom (sticky restored)', () => {
  let s = 'off'
  s = transition(s, 'send');           assert.equal(s, 'following')
  s = transition(s, 'user-scroll-up'); assert.equal(s, 'off')
  s = transition(s, 'reached-bottom'); assert.equal(s, 'following')
})

// ── no run-ended event ────────────────────────────────────────────────────────
// Follow persists through run completion; the user stops it by scrolling up.
test('run ending does not change follow state (no run-ended event exists)', () => {
  // Verify that none of the existing events accidentally turns off a following
  // state except user-scroll-up and switch-run.
  assert.equal(transition('following', 'send'), 'following')
  assert.equal(transition('following', 'latest-click'), 'following')
})

// ── isUserDrivenScroll ────────────────────────────────────────────────────────

test('isUserDrivenScroll: a recent input blames the user', () => {
  assert.equal(isUserDrivenScroll(1000, 1000 + USER_INPUT_WINDOW_MS, false), true)
})

test('isUserDrivenScroll: no input lately is the layout (turn end settling), not the user', () => {
  assert.equal(isUserDrivenScroll(1000, 1001 + USER_INPUT_WINDOW_MS, false), false)
  assert.equal(isUserDrivenScroll(0, 50_000, false), false)
})

test('isUserDrivenScroll: a held pointer (scrollbar drag) is the user however long', () => {
  assert.equal(isUserDrivenScroll(0, 50_000, true), true)
})

// ── isScrollKey ───────────────────────────────────────────────────────────────

test('isScrollKey: Enter sending a message is not scrolling', () => {
  assert.equal(isScrollKey('Enter', true), false)
  assert.equal(isScrollKey('Enter', false), false)
})

test('isScrollKey: scroll keys outside a text field scroll', () => {
  for (const k of ['PageUp', 'PageDown', 'ArrowUp', 'ArrowDown', 'Home', 'End', ' ']) assert.equal(isScrollKey(k, false), true)
})

test('isScrollKey: arrows / space typed in the composer are not scrolling', () => {
  assert.equal(isScrollKey('ArrowUp', true), false)
  assert.equal(isScrollKey(' ', true), false)
})

// ── open ──────────────────────────────────────────────────────────────────────

test('open: off → following (a run opened at its newest output)', () => {
  assert.equal(transition('off', 'open'), 'following')
})
