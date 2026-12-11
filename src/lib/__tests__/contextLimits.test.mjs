import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { mergeContextModel, selectContextModel } from '../contextLimits.ts'

describe('mergeContextModel', () => {
  it('re-attaches [1m] from selected when reported lacks it', () => {
    assert.equal(mergeContextModel('claude-opus-4-8', 'claude-opus-4-8[1m]'), 'claude-opus-4-8[1m]')
  })

  it('returns reported as-is when selected has no [1m]', () => {
    assert.equal(mergeContextModel('claude-sonnet-4-6', 'claude-sonnet-4-6'), 'claude-sonnet-4-6')
  })

  it('falls back to selected when reported is null', () => {
    assert.equal(mergeContextModel(null, 'claude-haiku-4-5[1m]'), 'claude-haiku-4-5[1m]')
  })

  it('returns null when both are null', () => {
    assert.equal(mergeContextModel(null, null), null)
  })
})

describe('selectContextModel', () => {
  it('returns runModel for a started run (status done)', () => {
    assert.equal(selectContextModel('done', 'claude-opus-4-8[1m]', 'claude-haiku-4-5', 'claude-sonnet-4-6'), 'claude-opus-4-8[1m]')
  })

  it('returns runModel for a running run', () => {
    assert.equal(selectContextModel('running', 'claude-sonnet-4-6', null, 'claude-haiku-4-5'), 'claude-sonnet-4-6')
  })

  it('changing Settings/pin mid-run does not change the context model of an already-running session', () => {
    // Simulates: run started with 1M opus, user changes Settings to haiku => still 1M opus
    assert.equal(selectContextModel('running', 'claude-opus-4-8[1m]', 'claude-haiku-4-5', 'claude-haiku-4-5'), 'claude-opus-4-8[1m]')
  })

  it('fetched run uses pin when set', () => {
    assert.equal(selectContextModel('fetched', null, 'claude-opus-4-8[1m]', 'claude-haiku-4-5'), 'claude-opus-4-8[1m]')
  })

  it('fetched run falls back to settingsDefault when no pin', () => {
    assert.equal(selectContextModel('fetched', null, null, 'claude-sonnet-4-6'), 'claude-sonnet-4-6')
  })

  it('fetched run uses settingsDefault over empty pin', () => {
    assert.equal(selectContextModel('fetched', null, '', 'claude-sonnet-4-6'), 'claude-sonnet-4-6')
  })

  it('sonnet run (200k) with Settings [1m] uses 200k (runModel takes priority when started)', () => {
    // Started with sonnet (200k), Settings later shows 1M: meter should read 200k
    assert.equal(selectContextModel('done', 'claude-sonnet-4-6', 'claude-opus-4-8[1m]', 'claude-opus-4-8[1m]'), 'claude-sonnet-4-6')
  })

  it('returns null when status is null and no pin or default', () => {
    assert.equal(selectContextModel(null, null, null, null), null)
  })
})
