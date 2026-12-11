/**
 * Tests for src/lib/remoteContextModel.ts
 *
 * Run with:  node --test src/lib/__tests__/remoteContextModel.test.mjs
 */
import { describe, it } from 'node:test'
import assert from 'node:assert/strict'

// The module under test.  Imported as .ts because the project's node --test
// config already has ts-node / tsx support.
import { remoteContextModel } from '../remoteContextModel.ts'

// ── idle (not running) ───────────────────────────────────────────────────────

describe('remoteContextModel – idle', () => {
  it('returns null when everything is null', () => {
    assert.equal(remoteContextModel(null, false, null, null, null), null)
  })

  it('falls back to selectionModel when nothing else is set', () => {
    assert.equal(
      remoteContextModel(null, false, null, null, 'claude-sonnet-4-5'),
      'claude-sonnet-4-5',
    )
  })

  it('prefers modelPin over selectionModel', () => {
    assert.equal(
      remoteContextModel(null, false, null, 'claude-opus-5-5', 'claude-sonnet-4-5'),
      'claude-opus-5-5',
    )
  })

  it('modelPin with [1m] propagates to streamModel', () => {
    assert.equal(
      remoteContextModel('claude-sonnet-4-5', false, null, 'claude-sonnet-4-5[1m]', null),
      'claude-sonnet-4-5[1m]',
    )
  })

  it('selectionModel with [1m] propagates to streamModel when no pin', () => {
    assert.equal(
      remoteContextModel('claude-opus-5', false, null, null, 'claude-opus-5[1m]'),
      'claude-opus-5[1m]',
    )
  })

  it('infoModel is used as last-resort fallback when pin and selection are absent', () => {
    assert.equal(
      remoteContextModel(null, false, 'claude-haiku-3', null, null),
      'claude-haiku-3',
    )
  })

  it('streamModel returned as-is when no [1m] hint anywhere', () => {
    assert.equal(
      remoteContextModel('claude-sonnet-4-5', false, null, 'claude-opus-5', null),
      'claude-sonnet-4-5',
    )
  })
})

// ── running ──────────────────────────────────────────────────────────────────

describe('remoteContextModel – running', () => {
  it('running: infoModel [1m] propagates to streamModel', () => {
    assert.equal(
      remoteContextModel('claude-sonnet-4-5', true, 'claude-sonnet-4-5[1m]', null, null),
      'claude-sonnet-4-5[1m]',
    )
  })

  it('running: infoModel without [1m] does not upgrade streamModel', () => {
    assert.equal(
      remoteContextModel('claude-sonnet-4-5', true, 'claude-sonnet-4-5', null, null),
      'claude-sonnet-4-5',
    )
  })

  it('running: infoModel beats modelPin for the [1m] hint', () => {
    // infoModel[1m] is authoritative; modelPin with [1m] would also work but
    // when both are present we use infoModel first.
    assert.equal(
      remoteContextModel('claude-sonnet', true, 'claude-sonnet[1m]', 'claude-opus[1m]', null),
      'claude-sonnet[1m]',
    )
  })

  it('running: falls back to modelPin when infoModel is null', () => {
    assert.equal(
      remoteContextModel('claude-sonnet-4-5', true, null, 'claude-sonnet-4-5[1m]', null),
      'claude-sonnet-4-5[1m]',
    )
  })

  it('running: falls back to selectionModel when infoModel and modelPin are null', () => {
    assert.equal(
      remoteContextModel('claude-haiku', true, null, null, 'claude-haiku[1m]'),
      'claude-haiku[1m]',
    )
  })

  it('running: returns infoModel directly when streamModel is null', () => {
    assert.equal(
      remoteContextModel(null, true, 'claude-opus-5[1m]', null, null),
      'claude-opus-5[1m]',
    )
  })

  it('running with no info: returns streamModel unchanged', () => {
    assert.equal(
      remoteContextModel('claude-sonnet-4-5', true, null, null, null),
      'claude-sonnet-4-5',
    )
  })
})

// ── edge cases ───────────────────────────────────────────────────────────────

describe('remoteContextModel – edge cases', () => {
  it('empty string modelPin treated as falsy (no pin)', () => {
    assert.equal(
      remoteContextModel(null, false, null, '', 'claude-sonnet-4-5'),
      'claude-sonnet-4-5',
    )
  })

  it('empty string selectionModel treated as falsy', () => {
    assert.equal(
      remoteContextModel(null, false, null, null, ''),
      null,
    )
  })
})
