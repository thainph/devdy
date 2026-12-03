import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  contextPercent,
  contextTone,
  ringDash,
  sessionStatusKind,
  sessionSubtitle,
} from '../controllerSessionStatus.ts'

describe('sessionStatusKind', () => {
  const base = { hasRun: true, running: false, pending: false, runStatus: 'idle' }
  it('shows nothing for a draft', () => {
    assert.equal(sessionStatusKind({ ...base, hasRun: false, running: true }), null)
  })
  it('a pending permission wins over running', () => {
    assert.equal(sessionStatusKind({ ...base, running: true, pending: true }), 'waiting')
  })
  it('running, then the last status', () => {
    assert.equal(sessionStatusKind({ ...base, running: true }), 'running')
    assert.equal(sessionStatusKind({ ...base, runStatus: 'failed' }), 'error')
    assert.equal(sessionStatusKind({ ...base, runStatus: 'error' }), 'error')
    assert.equal(sessionStatusKind({ ...base, runStatus: 'cancelled' }), 'done')
    assert.equal(sessionStatusKind({ ...base, runStatus: null }), 'done')
  })
})

describe('sessionSubtitle', () => {
  it('joins the known parts', () => {
    assert.equal(sessionSubtitle('devdy', 'Opus 4.5'), 'devdy · Opus 4.5')
    assert.equal(sessionSubtitle('', 'Opus 4.5'), 'Opus 4.5')
    assert.equal(sessionSubtitle('devdy', null), 'devdy')
    assert.equal(sessionSubtitle(undefined, '  '), '')
  })
})

describe('context chip', () => {
  it('computes a clamped percent', () => {
    assert.equal(contextPercent(82_000, 200_000), 41)
    assert.equal(contextPercent(300_000, 200_000), 100)
    assert.equal(contextPercent(10, 0), 0)
    assert.equal(contextPercent(0, 200_000), 0)
  })
  it('turns amber from 80% and red when full', () => {
    assert.equal(contextTone(79), 'ok')
    assert.equal(contextTone(80), 'warn')
    assert.equal(contextTone(100), 'over')
  })
  it('draws the ring share', () => {
    assert.equal(ringDash(0, 6), '0.0 37.7')
    assert.equal(ringDash(50, 6), '18.8 37.7')
    assert.equal(ringDash(150, 6), '37.7 37.7')
  })
})
