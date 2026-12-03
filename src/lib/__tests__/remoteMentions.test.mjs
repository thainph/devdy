// Unit tests for lib/remoteMentions.ts (Remote Controller Mentions tab).
// Run: node --test src/lib/__tests__/remoteMentions.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mentionAction } from '../remoteMentions.ts'

test('mentionAction: a start in flight wins', () => {
  assert.equal(mentionAction(null, true), 'starting')
  assert.equal(mentionAction('r1', true), 'starting')
})

test('mentionAction: a linked session is opened, never re-checked', () => {
  assert.equal(mentionAction('r1', false), 'view')
})

test('mentionAction: no session offers a check', () => {
  assert.equal(mentionAction(null, false), 'check')
})

