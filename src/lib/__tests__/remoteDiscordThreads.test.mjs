// Unit tests for Discord threads on the web client (host feature `discord_threads`):
// reading `provider` / `discord_token`, and the store's sources and wording.
// Run: node --test src/lib/__tests__/remoteDiscordThreads.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { parseStreamPayload, toSlackThreadDetail } from '../../controller/protocol.ts'
import { createSlackStore } from '../../controller/slackStore.ts'
import { mapThreadSummary } from '../../controller/desktop/sources/slack.ts'

const DISCORD = 'https://discord.com/channels/900000000000000001/900000000000000002'
const SLACK = 'https://acme.slack.com/archives/C01234567/p1748679600000001'
const row = (over = {}) => ({ id: 't1', title: 'T', fetch_status: 'ready', thread_url: SLACK, ...over })
const list = (threads, query) => parseStreamPayload({ kind: 'slack_thread_list', threads, query })
const providerOfRow = (over) => list([row(over)]).threads[0].provider

function harness() {
  const sent = []
  const store = createSlackStore(
    (cmd, onAck) => (sent.push({ cmd, onAck }), true),
    (reason, provider) => `${provider}:${reason}`,
  )
  return { store, sent, refuse: (i, reason) => sent[i].onAck?.(false, reason, null, null) }
}

test('provider: a known value wins, anything else is read off the URL, then Slack', () => {
  assert.equal(providerOfRow({ provider: 'discord' }), 'discord')
  assert.equal(providerOfRow({ provider: 'slack', thread_url: DISCORD }), 'slack')
  for (const provider of [undefined, null, 'teams', 'Discord', 7, {}]) {
    assert.equal(providerOfRow({ provider, thread_url: DISCORD }), 'discord')
    assert.equal(providerOfRow({ provider }), 'slack')
  }
  assert.equal(providerOfRow({ thread_url: null }), 'slack')
  assert.equal(toSlackThreadDetail({ ...row({ thread_url: DISCORD }), messages: [] }).provider, 'discord')
  assert.equal(mapThreadSummary(list([row({ provider: 'discord' })]).threads[0]).provider, 'discord')
})

test('discord_token: only a boolean counts', async () => {
  const token = (v) => parseStreamPayload({ kind: 'slack_token_status', state: 'ok', discord_token: v }).discord_token
  assert.deepEqual([true, false, undefined, null, 'false', 0].map(token), [true, false, null, null, null, null])
})

test('sources: a search never drops a provider; a removal and a reset do', () => {
  const { store } = harness()
  store.apply(list([row(), row({ id: 't2', provider: 'discord' })]))
  assert.deepEqual(store.state.sources, ['slack', 'discord'])
  store.load('x')
  store.apply(list([row()], 'x'))
  assert.deepEqual(store.state.sources, ['slack', 'discord'])
  store.load('')
  store.apply(list([row(), row({ id: 't2', provider: 'discord' })]))
  store.apply({ kind: 'slack_thread_removed', id: 't2' })
  assert.deepEqual(store.state.sources, ['slack'])
  store.reset()
  assert.deepEqual(store.state.sources, [])
})

test('refusals are worded for the thread\'s (or the added link\'s) provider', () => {
  const { store, sent, refuse } = harness()
  store.apply(list([row(), row({ id: 't2', provider: 'discord' })]))
  store.refresh('t2')
  refuse(sent.length - 1, 'no_token')
  assert.equal(store.state.error, 'discord:no_token')
  void store.addThread(DISCORD, null, 'm1')
  refuse(sent.length - 1, 'not_a_thread')
  assert.equal(store.state.error, 'discord:not_a_thread')
  void store.addThread(SLACK, null, 'm2')
  refuse(sent.length - 1, 'invalid_link')
  assert.equal(store.state.error, 'slack:invalid_link')
})

test('the phone bundle words every Discord code the desktop does, in both languages', () => {
  for (const l of ['en', 'vi']) {
    const read = (ns) => JSON.parse(readFileSync(new URL(`../../i18n/locales/${l}/${ns}.json`, import.meta.url), 'utf8'))
    const phone = read('controller').slack.discord.errors
    // `rate_limited` on an ack is the Host's own limiter; `superseded` never reaches the web.
    const generic = new Set(['rate_limited', 'superseded'])
    for (const code of Object.keys(read('slackThread').discordErrors)) {
      assert.equal(code in phone, !generic.has(code), `${l} ${code}`)
    }
    // Job failures that are not Discord's: never "Discord returned an error".
    for (const code of ['translate_failed', 'internal']) assert.ok(phone[code], `${l} ${code}`)
  }
})
