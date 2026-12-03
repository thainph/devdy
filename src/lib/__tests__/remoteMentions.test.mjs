// Unit tests for lib/remoteMentions.ts (Remote Controller Mentions tab).
// Run: node --test src/lib/__tests__/remoteMentions.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mentionAction, mentionCategory, mentionCounts, mentionsIn, mentionsToReply } from '../remoteMentions.ts'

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


test('mentionCategory: the Host category, else reply until answered', () => {
  assert.equal(mentionCategory({ category: 'fyi' }), 'fyi')
  assert.equal(mentionCategory({ category: 'done', answered: false }), 'done')
  assert.equal(mentionCategory({ category: '', answered: false }), 'reply')
  assert.equal(mentionCategory({ category: '', answered: true }), 'done')
})

test('mentionsToReply: counts the reply category (the tab badge)', () => {
  assert.equal(mentionsToReply(null), 0)
  assert.equal(
    mentionsToReply([{ category: 'reply' }, { category: 'fyi' }, { category: '', answered: false }, { category: 'done' }]),
    2,
  )
})

test('mentionCounts / mentionsIn: one filter per category, Host order kept', () => {
  const items = [
    { key: 'a', category: 'fyi' },
    { key: 'b', category: 'reply' },
    { key: 'c', category: '', answered: true },
    { key: 'd', category: 'reply' },
  ]
  assert.deepEqual(mentionCounts(items), { reply: 2, fyi: 1, done: 1 })
  assert.deepEqual(
    mentionsIn(items, 'reply').map((m) => m.key),
    ['b', 'd'],
  )
  assert.deepEqual(
    mentionsIn(items, 'done').map((m) => m.key),
    ['c'],
  )
})
