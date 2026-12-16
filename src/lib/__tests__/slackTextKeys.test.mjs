// Run: node --test src/lib/__tests__/slackTextKeys.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { errorKey, phaseKey, warningKey } from '../slackTextKeys.ts'

const locale = (l) =>
  JSON.parse(readFileSync(new URL(`../../i18n/locales/${l}/slackThread.json`, import.meta.url), 'utf8'))
const hasIn = (messages) => (key) =>
  typeof key.split('.').slice(1).reduce((o, k) => o?.[k], messages) === 'string'

// discord-threads-contract / plan §3, plus the token commands' `superseded`.
const DISCORD_CODES = [
  'no_token', 'invalid_auth', 'missing_access', 'missing_history', 'content_intent_off', 'channel_not_found',
  'thread_not_found', 'not_a_thread', 'no_thread', 'dm_unsupported', 'rate_limited', 'network', 'discord_error',
  'reply_unsupported', 'post_missing_permission', 'thread_locked', 'invalid_link', 'superseded',
]

for (const l of ['en', 'vi']) {
  const has = hasIn(locale(l))
  test(`${l}: every Discord code has its own wording`, () => {
    for (const code of DISCORD_CODES) assert.equal(errorKey(code, 'discord', has), `slackThread.discordErrors.${code}`)
  })
  test(`${l}: the same code on Slack keeps the Slack wording`, () => {
    for (const code of ['no_token', 'invalid_auth', 'network', 'rate_limited'])
      assert.equal(errorKey(code, 'slack', has), `slackThread.errors.${code}`)
  })
}

test('on the web the token codes point to the desktop app, the others stay', () => {
  for (const l of ['en', 'vi']) {
    const has = hasIn(locale(l))
    for (const code of DISCORD_CODES) {
      const ns = ['no_token', 'invalid_auth'].includes(code) ? 'discordErrorsRemote' : 'discordErrors'
      assert.equal(errorKey(code, 'discord', has, true), `slackThread.${ns}.${code}`)
    }
    for (const code of ['no_token', 'no_token_for_workspace', 'invalid_auth', 'missing_scope'])
      assert.equal(errorKey(code, 'slack', has, true), `slackThread.errorsRemote.${code}`)
    assert.equal(errorKey('network', 'slack', has, true), 'slackThread.errors.network')
    assert.ok(has('slackThread.add.noDiscordTokenRemote'))
  }
})

test('shared codes fall back to the common wording, unknown ones to null', () => {
  const has = hasIn(locale('en'))
  assert.equal(errorKey('translate_failed', 'discord', has), 'slackThread.errors.translate_failed')
  assert.equal(errorKey('bogus', 'discord', has), null)
  assert.equal(errorKey('missing_history', 'slack', has), null)
  assert.equal(errorKey(null, 'discord', has), null)
})

test('warnings and phases per provider', () => {
  const has = hasIn(locale('en'))
  assert.equal(warningKey('truncated', 'discord', has), 'slackThread.discordWarnings.truncated')
  assert.equal(warningKey('truncated', 'slack', has), 'slackThread.warnings.truncated')
  assert.equal(warningKey('translate_partial', 'discord', has), 'slackThread.warnings.translate_partial')
  assert.equal(phaseKey('auth', 'discord', has), 'slackThread.discordPhase.auth')
  assert.equal(phaseKey('auth', 'slack', has), 'slackThread.phase.auth')
  assert.equal(phaseKey('messages', 'discord', has), 'slackThread.phase.messages')
})
