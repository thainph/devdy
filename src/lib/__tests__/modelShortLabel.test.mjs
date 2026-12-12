import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { shortModelLabel } from '../modelShortLabel.ts'

describe('shortModelLabel', () => {
  it('maps known claude models', () => {
    assert.equal(shortModelLabel('claude-opus-5-5[1m]'), 'Opus 5.5 1M')
    assert.equal(shortModelLabel('claude-sonnet-4-6'), 'Sonnet 4.6')
    assert.equal(shortModelLabel('claude-haiku-4-5'), 'Haiku 4.5')
  })

  it('maps known gpt/codex models', () => {
    assert.equal(shortModelLabel('gpt-6.1-terra'), 'Terra 6.1')
    assert.equal(shortModelLabel('gpt-6-astra'), 'Astra 6')
  })

  it('strips claude- prefix for unknown claude models', () => {
    assert.equal(shortModelLabel('claude-unknown-9-9'), 'unknown-9-9')
  })

  it('strips bracket suffix', () => {
    assert.equal(shortModelLabel('claude-unknown-9-9[2m]'), 'unknown-9-9')
  })

  it('returns id unchanged for non-claude non-known models', () => {
    assert.equal(shortModelLabel('gpt-5.5'), 'gpt-5.5')
  })

  it('returns empty string for empty input', () => {
    assert.equal(shortModelLabel(''), '')
  })
})
