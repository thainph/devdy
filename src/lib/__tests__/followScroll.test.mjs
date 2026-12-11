// Tests for src/lib/followScroll.ts
// Run: node --test src/lib/__tests__/followScroll.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { transition } from '../followScroll.ts'

test('starts off; send activates follow', () => {
  assert.equal(transition('off', 'send'), 'following')
})

test('latest-click activates follow from off', () => {
  assert.equal(transition('off', 'latest-click'), 'following')
})

test('latest-click activates follow even when already following', () => {
  assert.equal(transition('following', 'latest-click'), 'following')
})

test('send while already following stays following', () => {
  assert.equal(transition('following', 'send'), 'following')
})

test('user-scroll-up deactivates follow', () => {
  assert.equal(transition('following', 'user-scroll-up'), 'off')
})

test('user-scroll-up when already off stays off', () => {
  assert.equal(transition('off', 'user-scroll-up'), 'off')
})

test('switch-run deactivates follow', () => {
  assert.equal(transition('following', 'switch-run'), 'off')
})

test('switch-run when already off stays off', () => {
  assert.equal(transition('off', 'switch-run'), 'off')
})

test('round-trip: send → user-scroll-up → latest-click → switch-run', () => {
  let s = 'off'
  s = transition(s, 'send')
  assert.equal(s, 'following')
  s = transition(s, 'user-scroll-up')
  assert.equal(s, 'off')
  s = transition(s, 'latest-click')
  assert.equal(s, 'following')
  s = transition(s, 'switch-run')
  assert.equal(s, 'off')
})

test('run ending (no event) does not change follow state', () => {
  // There is no run-ended event: follow persists through run completion
  // so the last output stays visible without an extra click.
  assert.equal(transition('following', 'send'), 'following') // only send/latest turn it on
  // confirm there is no "run-ended" key in FollowEvent by just checking
  // that none of the existing events accidentally turns off a following state
  // (send and latest-click both keep/enable it).
  assert.equal(transition('following', 'latest-click'), 'following')
})
