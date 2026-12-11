import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { settingsModelForEngine, effectiveRunModel, modelsForEngine } from '../runSettings.ts'

describe('settingsModelForEngine', () => {
  it('returns claude_model for claude engine', () => {
    assert.equal(settingsModelForEngine('claude', { claude_model: 'claude-sonnet-4-6', codex_model: 'gpt-5' }), 'claude-sonnet-4-6')
  })

  it('returns codex_model for codex engine', () => {
    assert.equal(settingsModelForEngine('codex', { claude_model: 'claude-sonnet-4-6', codex_model: 'gpt-5' }), 'gpt-5')
  })

  it('defaults to claude when engine is null', () => {
    assert.equal(settingsModelForEngine(null, { claude_model: 'claude-haiku-4-5', codex_model: 'gpt-5' }), 'claude-haiku-4-5')
  })

  it('returns empty string when settings is null', () => {
    assert.equal(settingsModelForEngine('claude', null), '')
  })

  it('returns empty string when model not configured', () => {
    assert.equal(settingsModelForEngine('claude', { codex_model: 'gpt-5' }), '')
  })
})

describe('effectiveRunModel', () => {
  it('returns pinned model when set', () => {
    assert.equal(effectiveRunModel('claude-opus-5-5', 'claude-sonnet-4-6'), 'claude-opus-5-5')
  })

  it('falls back to settings model when no pin', () => {
    assert.equal(effectiveRunModel(null, 'claude-sonnet-4-6'), 'claude-sonnet-4-6')
  })

  it('falls back when pin is empty string', () => {
    assert.equal(effectiveRunModel('', 'claude-haiku-4-5'), 'claude-haiku-4-5')
  })
})

describe('modelsForEngine', () => {
  const opts = [
    { value: '', engine: '' },
    { value: 'claude-opus-5-5', engine: 'claude' },
    { value: 'claude-haiku-4-5', engine: 'claude' },
    { value: 'gpt-5', engine: 'codex' },
  ]

  it('keeps only the default entry and claude models for claude engine', () => {
    const result = modelsForEngine('claude', opts)
    assert.deepEqual(result.map(o => o.value), ['', 'claude-opus-5-5', 'claude-haiku-4-5'])
  })

  it('keeps only the default entry and codex models for codex engine', () => {
    const result = modelsForEngine('codex', opts)
    assert.deepEqual(result.map(o => o.value), ['', 'gpt-5'])
  })

  it('defaults to claude when engine is null', () => {
    const result = modelsForEngine(null, opts)
    assert.deepEqual(result.map(o => o.value), ['', 'claude-opus-5-5', 'claude-haiku-4-5'])
  })
})
