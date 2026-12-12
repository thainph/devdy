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
import { transition } from '../followScroll.ts'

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
