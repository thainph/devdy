import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { relayHost, secondsSince, shortFingerprint, showReconnectBar } from '../controllerConnectionInfo.ts'

describe('showReconnectBar', () => {
  it('hides only when connected and live', () => {
    assert.equal(showReconnectBar('connected', true), false)
    assert.equal(showReconnectBar('connected', false), true)
    assert.equal(showReconnectBar('reconnecting', true), true)
    assert.equal(showReconnectBar('error', false), true)
  })
})

describe('secondsSince', () => {
  it('floors whole seconds', () => {
    assert.equal(secondsSince(1_000, 13_900), 12)
  })

  it('is null when unknown and never negative', () => {
    assert.equal(secondsSince(null, 5_000), null)
    assert.equal(secondsSince(9_000, 5_000), 0)
  })
})

describe('relayHost', () => {
  it('keeps the host (and port) of a WSS URL', () => {
    assert.equal(relayHost('wss://relay.example.com/ws'), 'relay.example.com')
    assert.equal(relayHost('wss://127.0.0.1:8443/ws'), '127.0.0.1:8443')
  })

  it('returns the input when it does not parse', () => {
    assert.equal(relayHost('not a url'), 'not a url')
  })
})

describe('shortFingerprint', () => {
  it('groups the first hex digits', () => {
    assert.equal(shortFingerprint('9F3AC21E77B0DEADBEEF'), '9f3a·c21e·77b0')
  })

  it('copes with a short fingerprint', () => {
    assert.equal(shortFingerprint('9f3ac2'), '9f3a·c2')
    assert.equal(shortFingerprint(''), '')
  })
})
