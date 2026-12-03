// Unit tests for lib/storedChoice.ts (a filter remembered per device).
// Run: node --test src/lib/__tests__/storedChoice.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { parseChoice } from '../storedChoice.ts'

const CHOICES = ['reply', 'fyi', 'done']

test('parseChoice: a stored choice that is still offered', () => {
  assert.equal(parseChoice('fyi', CHOICES, 'reply'), 'fyi')
})

test('parseChoice: nothing stored, a stale value or junk falls back', () => {
  assert.equal(parseChoice(null, CHOICES, 'reply'), 'reply')
  assert.equal(parseChoice('gone', CHOICES, 'reply'), 'reply')
  assert.equal(parseChoice(42, CHOICES, 'reply'), 'reply')
})
