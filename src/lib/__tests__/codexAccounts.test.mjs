import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { codexStatusTone, codexPlanLabel, codexErrorCode, codexDeviceSecsLeft, formatSecsAsMMSS } from '../codexAccounts.ts'

describe('codexStatusTone', () => {
  it('returns text-success for ready', () => assert.equal(codexStatusTone('ready'), 'text-success'))
  it('returns text-warning for needs_login', () => assert.equal(codexStatusTone('needs_login'), 'text-warning'))
  it('returns text-destructive for error', () => assert.equal(codexStatusTone('error'), 'text-destructive'))
  it('returns text-muted-foreground for unknown', () => assert.equal(codexStatusTone('unknown'), 'text-muted-foreground'))
  it('returns text-muted-foreground for unexpected value', () => assert.equal(codexStatusTone('whatever'), 'text-muted-foreground'))
})

describe('codexPlanLabel', () => {
  it('capitalizes plus → Plus', () => assert.equal(codexPlanLabel('plus'), 'Plus'))
  it('capitalizes pro → Pro', () => assert.equal(codexPlanLabel('pro'), 'Pro'))
  it('capitalizes team → Team', () => assert.equal(codexPlanLabel('team'), 'Team'))
  it('returns empty string for null', () => assert.equal(codexPlanLabel(null), ''))
  it('returns empty string for undefined', () => assert.equal(codexPlanLabel(undefined), ''))
  it('returns empty string for empty string', () => assert.equal(codexPlanLabel(''), ''))
})

describe('codexErrorCode', () => {
  it('extracts code from JSON error', () => assert.equal(codexErrorCode('{"code":"codex_login_busy","message":"busy"}'), 'codex_login_busy'))
  it('returns null for plain string', () => assert.equal(codexErrorCode('some plain error'), null))
  it('returns null for JSON without code', () => assert.equal(codexErrorCode('{"message":"foo"}'), null))
  it('returns null for null', () => assert.equal(codexErrorCode(null), null))
})

describe('formatSecsAsMMSS', () => {
  it('formats 0 as 00:00', () => assert.equal(formatSecsAsMMSS(0), '00:00'))
  it('formats 61 as 01:01', () => assert.equal(formatSecsAsMMSS(61), '01:01'))
  it('formats 900 as 15:00', () => assert.equal(formatSecsAsMMSS(900), '15:00'))
  it('formats 59 as 00:59', () => assert.equal(formatSecsAsMMSS(59), '00:59'))
})

describe('codexDeviceSecsLeft', () => {
  it('returns null for null input', () => assert.equal(codexDeviceSecsLeft(null), null))
  it('returns null for undefined input', () => assert.equal(codexDeviceSecsLeft(undefined), null))
  it('returns null for already expired timestamp', () => {
    const past = new Date(Date.now() - 5000).toISOString()
    assert.equal(codexDeviceSecsLeft(past), null)
  })
  it('returns positive seconds for future timestamp', () => {
    const future = new Date(Date.now() + 10_000).toISOString()
    const secs = codexDeviceSecsLeft(future)
    assert.ok(secs !== null && secs > 0 && secs <= 10, `expected 1–10, got ${secs}`)
  })
})
