import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { hostErrorKey, isKnownHostCode, KNOWN_HOST_CODES } from '../controllerHostErrors.ts'

describe('hostErrorKey', () => {
  it('returns a key for known codes', () => {
    assert.equal(hostErrorKey('host_ack_timeout'), 'controller.errors.hostAckTimeout')
    assert.equal(hostErrorKey('connection_lost'), 'controller.errors.connectionLost')
    assert.equal(hostErrorKey('delivery_failed'), 'controller.errors.deliveryFailed')
    assert.equal(hostErrorKey('room_full'), 'controller.errors.roomFull')
    assert.equal(hostErrorKey('auth_failed'), 'controller.errors.authFailed')
    assert.equal(hostErrorKey('authentication_failed'), 'controller.errors.authFailed')
  })

  it('maps the run-action refusal codes', () => {
    assert.equal(hostErrorKey('protected'), 'controller.errors.protected')
    assert.equal(hostErrorKey('run_active'), 'controller.errors.runActive')
    assert.equal(hostErrorKey('action_failed'), 'controller.errors.actionFailed')
    assert.equal(hostErrorKey('malformed'), 'controller.errors.malformed')
    assert.equal(hostErrorKey('in_flight'), 'controller.errors.inFlight')
  })

  it('returns null for unknown codes', () => {
    assert.equal(hostErrorKey('some_unknown_code'), null)
    assert.equal(hostErrorKey('random'), null)
  })

  it('returns null for null/undefined', () => {
    assert.equal(hostErrorKey(null), null)
    assert.equal(hostErrorKey(undefined), null)
  })

  it('returns null for empty string', () => {
    assert.equal(hostErrorKey(''), null)
  })
})

describe('isKnownHostCode', () => {
  it('returns true for known codes', () => {
    assert.ok(isKnownHostCode('host_ack_timeout'))
    assert.ok(isKnownHostCode('connection_lost'))
    assert.ok(isKnownHostCode('delivery_failed'))
  })

  it('returns false for unknown codes', () => {
    assert.equal(isKnownHostCode('not_a_code'), false)
    assert.equal(isKnownHostCode(''), false)
  })
})

describe('KNOWN_HOST_CODES', () => {
  it('is a non-empty array of strings', () => {
    assert.ok(Array.isArray(KNOWN_HOST_CODES))
    assert.ok(KNOWN_HOST_CODES.length > 0)
    assert.ok(KNOWN_HOST_CODES.every((c) => typeof c === 'string'))
  })

  it('every code maps to a key', () => {
    for (const code of KNOWN_HOST_CODES) {
      const key = hostErrorKey(code)
      assert.ok(key !== null, `Code "${code}" should map to a key`)
      assert.ok(key.startsWith('controller.errors.'), `Key "${key}" should start with controller.errors.`)
    }
  })
})
