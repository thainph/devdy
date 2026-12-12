/**
 * Pure-logic tests for the phone session header utilities.
 * Run with: node --test src/lib/__tests__/phoneHeader.test.mjs
 */
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { phoneContextTone } from '../controllerSessionStatus.ts'

test('phoneContextTone: returns ok for 0%', () => {
  assert.equal(phoneContextTone(0), 'ok')
})

test('phoneContextTone: returns ok below 70%', () => {
  assert.equal(phoneContextTone(69), 'ok')
})

test('phoneContextTone: returns warn at exactly 70%', () => {
  assert.equal(phoneContextTone(70), 'warn')
})

test('phoneContextTone: returns warn between 70% and 85%', () => {
  assert.equal(phoneContextTone(84), 'warn')
})

test('phoneContextTone: returns hot at exactly 85%', () => {
  assert.equal(phoneContextTone(85), 'hot')
})

test('phoneContextTone: returns hot above 85%', () => {
  assert.equal(phoneContextTone(100), 'hot')
})
