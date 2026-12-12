import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { shortModelLabel } from '../modelShortLabel.ts'

describe('shortModelLabel', () => {
  it('formats claude-opus-5-5[1m]', () => {
    assert.equal(shortModelLabel('claude-opus-5-5[1m]'), 'Opus 5.5 1M')
  })
  it('formats claude-opus-5-5', () => {
    assert.equal(shortModelLabel('claude-opus-5-5'), 'Opus 5.5')
  })
  it('formats claude-opus-4-8[1m]', () => {
    assert.equal(shortModelLabel('claude-opus-4-8[1m]'), 'Opus 4.8 1M')
  })
  it('formats claude-sonnet-4-6', () => {
    assert.equal(shortModelLabel('claude-sonnet-4-6'), 'Sonnet 4.6')
  })
  it('formats claude-haiku-4-5', () => {
    assert.equal(shortModelLabel('claude-haiku-4-5'), 'Haiku 4.5')
  })
  it('formats claude-fable-5-1', () => {
    assert.equal(shortModelLabel('claude-fable-5-1'), 'Fable 5.1')
  })
  it('formats gpt-6.1-terra', () => {
    assert.equal(shortModelLabel('gpt-6.1-terra'), 'Terra 6.1')
  })
  it('formats gpt-6-astra', () => {
    assert.equal(shortModelLabel('gpt-6-astra'), 'Astra 6')
  })
  it('formats gpt-5.5 (version-only GPT)', () => {
    assert.equal(shortModelLabel('gpt-5.5'), 'GPT 5.5')
  })
  it('formats gpt-5.3-codex', () => {
    assert.equal(shortModelLabel('gpt-5.3-codex'), 'Codex 5.3')
  })
  it('falls back for unknown claude- id', () => {
    assert.equal(shortModelLabel('claude-unknown-future-5'), 'unknown-future-5')
  })
  it('returns empty string for empty input', () => {
    assert.equal(shortModelLabel(''), '')
  })
  it('falls back for a bare unknown id', () => {
    assert.equal(shortModelLabel('some-other-model'), 'some-other-model')
  })
})
