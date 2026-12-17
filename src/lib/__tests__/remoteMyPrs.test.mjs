// "My PRs" in the Remote Control web client: the wire parser, the list's load
// states and the store (refusals, per-Host seen records).
// Run: node --test src/lib/__tests__/remoteMyPrs.test.mjs
import { test, beforeEach } from 'node:test'
import assert from 'node:assert/strict'
import { myPrsPhase, onlyChangesRequested } from '../remoteMyPrs.ts'
import { hasNewResponse } from '../myPrs.ts'
import { parseStreamPayload } from '../../controller/protocol.ts'
import { createMyPrStore } from '../../controller/myPrStore.ts'

const raw = (over = {}) => ({
  key: 'acme/api#1', owner: 'acme', repo: 'api', number: 1, title: 'Fix login',
  html_url: 'https://github.example.test/acme/api/pull/1', updated_at: '2026-06-01T08:00:00Z',
  group: 'action',
  ...over,
})
const frame = (items, over = {}) => parseStreamPayload({
  kind: 'my_prs', items, fetched_at: '2026-06-01T09:00:00Z', refreshing: false, failed_accounts: [], ...over,
})
const only = (over) => frame([raw(over)]).items[0]

let saved
beforeEach(() => {
  saved = new Map()
  globalThis.localStorage = {
    getItem: (k) => saved.get(k) ?? null,
    setItem: (k, v) => { saved.set(k, v) },
  }
})

test('parser: values a newer Host may send fall back to safe ones', () => {
  assert.equal(only({ group: 'blocked' }).group, 'waiting')
  assert.equal(only({ group: undefined }).group, 'waiting')
  assert.equal(only({ group: 'ready' }).group, 'ready')
  const pr = only({
    reviewers: [
      { login: 'alice', state: 'mystery', kind: 'robot' },
      { login: 'bob', state: 'approved_stale', kind: 'team' },
    ],
    last_activity: { author: 'alice', kind: 'reacted', body: '', at: '2026-06-01T07:00:00Z' },
  })
  assert.deepEqual(pr.reviewers.map((r) => [r.state, r.kind]), [['pending', 'user'], ['approved_stale', 'team']])
  assert.equal(pr.last_activity.kind, 'commented')
})

test('parser: malformed rows and parts are dropped, the rest stays', () => {
  const items = frame([
    null, 'x', {}, raw({ number: '1' }), raw({ title: null }), raw({ html_url: 'javascript:alert(1)' }), raw(),
  ]).items
  assert.deepEqual(items.map((i) => i.key), ['acme/api#1'])
  const pr = only({
    reviewers: [null, 3, { state: 'approved' }, { login: 'bob', avatar_url: 'http://plain.example.test/a.png' }],
    threads: [null, { author: 'bob' }, { author: 'bob', body: 'Hi', created_at: '2026-06-01T07:00:00Z', line: 'x' }],
    last_activity: { author: 'bob' },
    unresolved_count: 'many',
    conflict: 'yes',
  })
  assert.deepEqual(pr.reviewers.map((r) => [r.login, r.avatar_url]), [['bob', null]])
  assert.deepEqual(pr.threads.map((t) => [t.body, t.line]), [['Hi', null]])
  assert.equal(pr.last_activity, null)
  assert.equal(pr.unresolved_count, 0)
  assert.equal(pr.conflict, false)
  assert.equal(parseStreamPayload({ kind: 'my_prs', items: 'none' }), null)
})

test('phase: a Host that has not fetched yet is loading, not empty', () => {
  const s = { items: null, refreshing: false, failed_accounts: [], fetchError: null, loadFailed: false }
  assert.equal(myPrsPhase(s), 'loading')
  assert.equal(myPrsPhase({ ...s, items: [], refreshing: true }), 'loading')
  assert.equal(myPrsPhase({ ...s, items: [] }), 'empty')
  assert.equal(myPrsPhase({ ...s, items: [], fetchError: 'refresh_failed' }), 'failed')
  assert.equal(myPrsPhase({ ...s, items: [], failed_accounts: ['Work'] }), 'failed')
  assert.equal(myPrsPhase({ ...s, loadFailed: true }), 'failed')
  assert.equal(myPrsPhase({ ...s, items: [1], fetchError: 'refresh_failed', loadFailed: true }), 'list')
})

test('store: a refused or unsent request stops the spinner and says why', () => {
  let ack
  let online = true
  const store = createMyPrStore((_cmd, onAck) => { ack = onAck; return online }, (r) => `msg:${r}`)
  store.refresh()
  assert.equal(store.state.refreshing, true)
  ack(false, 'rate_limited')
  assert.equal(store.state.refreshing, false)
  assert.equal(store.state.error, 'msg:rate_limited')
  assert.equal(store.state.loadFailed, true)

  store.apply(frame([raw()]))
  assert.equal(store.state.error, null)
  assert.equal(store.state.loadFailed, false)

  online = false
  store.refresh()
  assert.equal(store.state.refreshing, false)
  assert.equal(store.state.error, 'msg:not_connected')
  assert.equal(store.state.loadFailed, false, 'the list stays')
  assert.equal(store.state.items.length, 1)
})

test('store: a restarted Host with nothing fetched yet does not wipe the list', () => {
  const store = createMyPrStore(() => true, String)
  store.apply(frame([raw()]))
  store.apply(frame([], { fetched_at: null, refreshing: true }))
  assert.equal(store.state.items.length, 1)
  assert.equal(store.state.refreshing, true)
  store.apply(frame([]))
  assert.deepEqual(store.state.items, [])
})

test('store: seen records are per Host and start at once', () => {
  const at = new Date(Date.now() + 60_000).toISOString()
  const activity = { author: 'bob', kind: 'commented', body: 'Hi', at }
  const store = createMyPrStore(() => true, String)
  store.bindHost('aaa')
  const since = JSON.parse(saved.get('devdy.controller.myPrs.seen.aaa')).since
  assert.ok(since)
  store.apply(frame([raw({ last_activity: activity })]))
  assert.equal(hasNewResponse(store.state.items[0], store.state.seen), true)
  store.markItemSeen('acme/api#1')
  assert.equal(hasNewResponse(store.state.items[0], store.state.seen), false)

  store.reset()
  store.bindHost('bbb')
  store.apply(frame([raw({ last_activity: activity })]))
  assert.equal(hasNewResponse(store.state.items[0], store.state.seen), true)

  store.reset()
  store.bindHost('aaa')
  assert.deepEqual(store.state.seen, { since, keys: { 'acme/api#1': at } })
})

test('store: a mark made in another tab is merged, never lost', () => {
  const key = 'devdy.controller.myPrs.seen.aaa'
  const [t1, t2] = [60_000, 120_000].map((ms) => new Date(Date.now() + ms).toISOString())
  const pr = (n, at) => raw({ key: `acme/api#${n}`, number: n, last_activity: { author: 'bob', kind: 'commented', body: '', at } })
  const tabs = [0, 1].map(() => {
    const store = createMyPrStore(() => true, String)
    store.bindHost('aaa')
    store.apply(frame([pr(1, t1), pr(2, t2)]))
    return store
  })
  tabs[0].markItemSeen('acme/api#1')
  // The second tab has not heard of it yet; its own mark keeps the first.
  tabs[1].markItemSeen('acme/api#2')
  assert.deepEqual(JSON.parse(saved.get(key)).keys, { 'acme/api#1': t1, 'acme/api#2': t2 })
  tabs[0].onSeenStored(key, saved.get(key))
  assert.equal(hasNewResponse(tabs[0].state.items[1], tabs[0].state.seen), false)
  tabs[0].onSeenStored('devdy.controller.myPrs.seen.bbb', '{}')
  tabs[0].onSeenStored(key, 'not json')
  assert.deepEqual(tabs[0].state.seen.keys, { 'acme/api#1': t1, 'acme/api#2': t2 })
})

test('a PR needing the user only for a review says so', () => {
  const reviewers = [{ login: 'alice', state: 'changes_requested' }]
  assert.equal(onlyChangesRequested(only({ reviewers })), true)
  assert.equal(onlyChangesRequested(only({ reviewers, ci_state: 'FAILURE' })), false)
  assert.equal(onlyChangesRequested(only({ reviewers, unresolved_count: 1 })), false)
  assert.equal(onlyChangesRequested(only({ reviewers: [{ login: 'b', state: 'approved' }] })), false)
})
