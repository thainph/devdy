// Slack workspaces, auto-translation settings, "Translate this thread" and the
// native menu text. Run: node --test src/lib/__tests__/slackAccounts.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { autoTranslateKey, autoTranslateOn, upsertSlackAccount } from '../slackAccounts.ts'
import { canTranslateThread, retryJob } from '../slackTypes.ts'
import { menuText } from '../menuText.ts'
import { parseStreamPayload, toSlackThreadDetail } from '../../controller/protocol.ts'
import { createSlackStore } from '../../controller/slackStore.ts'
import { mapThreadSummary } from '../../controller/desktop/sources/slack.ts'

test('auto-translate: Slack defaults to on, Discord to off', () => {
  for (const s of [null, undefined, {}, { slackAutoTranslate: '', discordAutoTranslate: null }]) {
    assert.equal(autoTranslateOn(s, 'slack'), true)
    assert.equal(autoTranslateOn(s, 'discord'), false)
  }
})

test('auto-translate: a saved value wins, as text or boolean, per provider', () => {
  for (const v of [true, 'true']) assert.equal(autoTranslateOn({ [autoTranslateKey('discord')]: v }, 'discord'), true)
  for (const v of [false, 'false']) assert.equal(autoTranslateOn({ [autoTranslateKey('slack')]: v }, 'slack'), false)
  assert.equal(autoTranslateOn({ slackAutoTranslate: 'false' }, 'discord'), false)
  assert.equal(autoTranslateOn({ discordAutoTranslate: 'true' }, 'slack'), true)
})

test('upsert: the same workspace is replaced in place, a new one goes last', () => {
  const a = { id: 'a', teamName: 'A' }
  const b = { id: 'b', teamName: 'B' }
  const list = [a, b]
  assert.deepEqual(upsertSlackAccount(list, { id: 'a', teamName: 'A2' }).map((x) => x.teamName), ['A2', 'B'])
  assert.deepEqual(upsertSlackAccount(list, { id: 'c', teamName: 'C' }).map((x) => x.id), ['a', 'b', 'c'])
  // Tested `a`, merged into `b` (or under a new id): `a` goes away.
  assert.deepEqual(upsertSlackAccount(list, { id: 'b', teamName: 'B2' }, 'a').map((x) => x.teamName), ['B2'])
  assert.deepEqual(upsertSlackAccount(list, { id: 'c', teamName: 'C' }, 'a').map((x) => x.id), ['b', 'c'])
  assert.deepEqual(list, [a, b])
})

test('translate button: only with untranslated messages and no running or failed job', () => {
  const can = (untranslatedCount, fetchStatus = 'ready') => canTranslateThread({ untranslatedCount, fetchStatus })
  assert.equal(can(3), true)
  assert.equal(can(0), false)
  assert.equal(can(undefined), false)
  for (const s of ['pending', 'fetching', 'translating', 'error']) assert.equal(can(3, s), false)
})

test('Retry: a failed translation is translated again, anything else is refreshed', () => {
  const job = (fetchErrorCode, canTranslate = true, untranslatedCount = 2) =>
    retryJob({ fetchErrorCode, untranslatedCount }, canTranslate)
  assert.equal(job('translate_failed'), 'translateThread')
  assert.equal(job('translate_failed', false), 'refresh') // a Host without `slack_accounts`
  for (const n of [0, undefined]) assert.equal(retryJob({ fetchErrorCode: 'translate_failed', untranslatedCount: n }, true), 'refresh')
  for (const code of ['network', 'no_token', null]) assert.equal(job(code), 'refresh')
})

test('menu text: every & is doubled for the native menu', () => {
  assert.equal(menuText('Slack & Discord'), 'Slack && Discord')
  assert.equal(menuText('Todos'), 'Todos')
})

test('wire: untranslated_count is read when it is a number, and reaches the shared view', () => {
  const of = (untranslated_count) => ({ id: 't1', title: 'T', fetch_status: 'ready', untranslated_count })
  const summary = (v) => parseStreamPayload({ kind: 'slack_thread_list', threads: [of(v)] }).threads[0]
  assert.equal(summary(2).untranslated_count, 2)
  assert.equal(summary(0).untranslated_count, 0)
  for (const v of [undefined, null, '2']) assert.equal(summary(v).untranslated_count, undefined)
  assert.equal(toSlackThreadDetail({ ...of(4), messages: [] }).untranslated_count, 4)
  assert.equal(mapThreadSummary(summary(2)).untranslatedCount, 2)
  assert.equal(mapThreadSummary(summary(undefined)).untranslatedCount, undefined)
})

test('web store: translateThread sends slack_translate_thread and reports a refusal', async () => {
  const sent = []
  const store = createSlackStore(
    (cmd, onAck) => (sent.push({ cmd, onAck }), true),
    (reason) => `refused:${reason}`,
  )
  const ok = store.translateThread('t1')
  assert.deepEqual(sent[0].cmd, { kind: 'cmd', action: 'slack_translate_thread', item_id: 't1' })
  sent[0].onAck(true, null, null, null)
  assert.equal((await ok).ok, true)
  const refused = store.translateThread('t1')
  sent.at(-1).onAck(false, 'rate_limited', null, null)
  assert.deepEqual(await refused, { ok: false, reason: 'rate_limited' })
})
