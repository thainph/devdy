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
import { transition, isUserScrollUp } from '../followScroll.ts'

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
// Helper: build a ScrollMetrics object from named parts.
// dist = scrollHeight - scrollTop - clientHeight (distance to the bottom).
// "at bottom" means dist = 0 (scrollTop = scrollHeight - clientHeight).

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

test('isUserScrollUp: tiny scroll noise (≤ 2 px distance change) → false', () => {
  const prev = { scrollTop: 500, scrollHeight: 601, clientHeight: 100 } // dist = 1
  const next = { scrollTop: 499, scrollHeight: 601, clientHeight: 100 } // dist = 2 → Δ=1
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: exactly at threshold boundary (Δdist = 2 px) → false', () => {
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 498, scrollHeight: 600, clientHeight: 100 } // dist = 2 → Δ=2
  assert.equal(isUserScrollUp(prev, next), false)
})

test('isUserScrollUp: just above threshold (Δdist = 3 px) → true', () => {
  const prev = { scrollTop: 500, scrollHeight: 600, clientHeight: 100 } // dist = 0
  const next = { scrollTop: 497, scrollHeight: 600, clientHeight: 100 } // dist = 3 → Δ=3
  assert.equal(isUserScrollUp(prev, next), true)
})

// ── no run-ended event ────────────────────────────────────────────────────────
// Follow persists through run completion; the user stops it by scrolling up.
test('run ending does not change follow state (no run-ended event exists)', () => {
  // Verify that none of the existing events accidentally turns off a following
  // state except user-scroll-up and switch-run.
  assert.equal(transition('following', 'send'), 'following')
  assert.equal(transition('following', 'latest-click'), 'following')
})
