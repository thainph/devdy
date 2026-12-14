// Unit tests for lib/engines.ts
// Run: node --test src/lib/__tests__/engines.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  formatBytes,
  isInstalling,
  isReady,
  isRetryable,
  errorCodeToBannerKey,
  stateToBadgeTone,
  engineDisplayName,
  engineDownloadSize,
  isRequired,
  progressPercent,
  blockReasonForEngine,
  engineErrorCode,
  engineErrorMessageKey,
  shouldApplyProgress,
} from '../engines.ts'

test('formatBytes formats zero', () => {
  assert.equal(formatBytes(0), '0 B')
})

test('formatBytes formats bytes below 1 KB', () => {
  assert.equal(formatBytes(512), '512 B')
})

test('formatBytes formats KB range', () => {
  assert.equal(formatBytes(1536), '1.5 KB')
})

test('formatBytes formats MB range', () => {
  assert.equal(formatBytes(75 * 1024 * 1024), '75 MB')
  assert.equal(formatBytes(1024 * 1024), '1 MB')
})

test('formatBytes formats GB range', () => {
  assert.equal(formatBytes(1.5 * 1024 * 1024 * 1024), '1.50 GB')
})

test('isInstalling returns true only for installing state', () => {
  assert.equal(isInstalling('installing'), true)
  assert.equal(isInstalling('ok'), false)
  assert.equal(isInstalling('missing'), false)
  assert.equal(isInstalling('error'), false)
})

test('isReady returns true only for ok state', () => {
  assert.equal(isReady('ok'), true)
  assert.equal(isReady('installing'), false)
  assert.equal(isReady('missing'), false)
})

test('isRetryable returns true for broken and error states', () => {
  assert.equal(isRetryable('broken'), true)
  assert.equal(isRetryable('error'), true)
  assert.equal(isRetryable('ok'), false)
  assert.equal(isRetryable('missing'), false)
  assert.equal(isRetryable('installing'), false)
})

test('errorCodeToBannerKey maps codes correctly', () => {
  assert.equal(errorCodeToBannerKey('engine_installing'), 'updating')
  assert.equal(errorCodeToBannerKey('engine_outdated'), 'updating')
  assert.equal(errorCodeToBannerKey('engine_missing'), 'missing')
  assert.equal(errorCodeToBannerKey('engine_unsupported_platform'), 'unsupported')
  assert.equal(errorCodeToBannerKey('engine_download_failed'), 'error')
  assert.equal(errorCodeToBannerKey('engine_broken'), 'error')
  assert.equal(errorCodeToBannerKey('engine_io'), 'error')
  assert.equal(errorCodeToBannerKey('unknown'), 'error')
})

test('stateToBadgeTone maps states to correct tones', () => {
  assert.equal(stateToBadgeTone('ok'), 'success')
  assert.equal(stateToBadgeTone('installing'), 'info')
  assert.equal(stateToBadgeTone('outdated'), 'warning')
  assert.equal(stateToBadgeTone('missing'), 'muted')
  assert.equal(stateToBadgeTone('broken'), 'error')
  assert.equal(stateToBadgeTone('error'), 'error')
  assert.equal(stateToBadgeTone('checking'), 'muted')
})

test('engineDisplayName returns friendly names', () => {
  assert.equal(engineDisplayName('claude'), 'Claude Code')
  assert.equal(engineDisplayName('codex'), 'Codex')
  assert.equal(engineDisplayName('node'), 'Node.js')
})

test('isRequired marks claude and node as required', () => {
  assert.equal(isRequired('claude'), true)
  assert.equal(isRequired('node'), true)
  assert.equal(isRequired('codex'), false)
})

test('engineDownloadSize returns a string for all engines', () => {
  for (const engine of ['claude', 'codex', 'node']) {
    const size = engineDownloadSize(engine)
    assert.ok(typeof size === 'string' && size.length > 0, `size for ${engine} should be non-empty string`)
  }
})

test('progressPercent returns null when total is null', () => {
  assert.equal(progressPercent(50, null), null)
})

test('progressPercent calculates percentage correctly', () => {
  assert.equal(progressPercent(0, 100), 0)
  assert.equal(progressPercent(50, 100), 50)
  assert.equal(progressPercent(100, 100), 100)
  assert.equal(progressPercent(39, 75), 52)
})

test('progressPercent clamps at 100', () => {
  assert.equal(progressPercent(200, 100), 100)
})

test('progressPercent returns null when total is zero', () => {
  assert.equal(progressPercent(0, 0), null)
})

test('blockReasonForEngine returns null when all ready', () => {
  const store = { canRunClaude: true, canRunCodex: true, nodeReady: true }
  assert.equal(blockReasonForEngine('claude', store), null)
  assert.equal(blockReasonForEngine('codex', store), null)
})

test('blockReasonForEngine returns needsEngine when node not ready', () => {
  const store = { canRunClaude: true, canRunCodex: true, nodeReady: false }
  assert.equal(blockReasonForEngine('claude', store), 'engines.tooltip.needsEngine')
  assert.equal(blockReasonForEngine('codex', store), 'engines.tooltip.needsEngine')
})

test('blockReasonForEngine returns needsEngine when claude not ready', () => {
  const store = { canRunClaude: false, canRunCodex: true, nodeReady: true }
  assert.equal(blockReasonForEngine('claude', store), 'engines.tooltip.needsEngine')
})

test('blockReasonForEngine returns needsCodex when codex not ready', () => {
  const store = { canRunClaude: true, canRunCodex: false, nodeReady: true }
  assert.equal(blockReasonForEngine('codex', store), 'engines.tooltip.needsCodex')
})

test('engineErrorCode reads objects and JSON strings, ignores other errors', () => {
  assert.equal(engineErrorCode({ code: 'engine_in_use', engine: 'codex', message: 'x' }), 'engine_in_use')
  assert.equal(engineErrorCode('{"code":"engine_io","engine":"codex","message":"x"}'), 'engine_io')
  assert.equal(engineErrorCode('boom'), null)
  assert.equal(engineErrorCode({ code: 'other' }), null)
  assert.equal(engineErrorCode(null), null)
})

test('engineErrorMessageKey maps engine_in_use to its own message, the rest to generic', () => {
  assert.equal(engineErrorMessageKey({ code: 'engine_in_use' }), 'engines.errors.engine_in_use')
  assert.equal(engineErrorMessageKey({ code: 'engine_installing' }), 'engines.errors.engine_installing')
  assert.equal(engineErrorMessageKey({ code: 'engine_io', message: 'raw provider text' }), 'engines.errors.generic')
  assert.equal(engineErrorMessageKey(new Error('x')), 'engines.errors.generic')
})

test('shouldApplyProgress starts showing an install begun elsewhere, but not a cancelled one', () => {
  assert.equal(shouldApplyProgress('installing', false), true)
  assert.equal(shouldApplyProgress('installing', true), true)
  assert.equal(shouldApplyProgress('outdated', false), true, 'updater-started job')
  assert.equal(shouldApplyProgress('missing', true), false, 'late event of a cancelled job')
})
