// Unit tests for lib/remoteDesktop/tabStatus.ts (the Remote desktop layout's
// browser tab title and favicon badge).
// Run: node --test src/lib/__tests__/tabStatus.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { faviconBadge, hasNewIds, tabStatus, tabTitle } from '../remoteDesktop/tabStatus.ts'

const base = { connection: 'ok', pending: 0, pendingProjects: [], running: 0, label: 'PR Inbox' }
// A translator that echoes the key and its params, so the tests pin both.
const t = (key, params) => {
  const k = key.replace('remoteDesktop.tabTitle.', '')
  return params ? `${k}:${JSON.stringify(params)}` : k
}

test('offline wins over everything', () => {
  const s = tabStatus({ ...base, connection: 'down', pending: 3, pendingProjects: ['a'], running: 2 })
  assert.equal(s.kind, 'offline')
  assert.equal(tabTitle(s, t), 'offline')
  assert.deepEqual(faviconBadge(s), { tone: 'off' })
})

test('a reconnect blip is not offline', () => {
  assert.equal(tabStatus({ ...base, connection: 'wait', running: 1 }).kind, 'running')
})

test('pending names the oldest project and counts the others', () => {
  const s = tabStatus({ ...base, pending: 3, pendingProjects: ['devdy', 'yahagi'], running: 2 })
  assert.equal(s.kind, 'pending')
  assert.equal(tabTitle(s, t), 'pendingMore:{"count":3,"project":"devdy","more":1}')
  assert.equal(tabTitle({ ...s, more: 0 }, t), 'pending:{"count":3,"project":"devdy"}')
  assert.equal(tabTitle({ ...s, project: null }, t), 'pendingBare:{"count":3}')
  assert.equal(tabTitle(s, t, true), 'alert')
})

test('pending badge caps at 9+', () => {
  const at = (n) => faviconBadge(tabStatus({ ...base, pending: n, pendingProjects: ['p'] }))
  assert.deepEqual(at(1), { tone: 'red', text: '1' })
  assert.deepEqual(at(9), { tone: 'red', text: '9' })
  assert.deepEqual(at(12), { tone: 'red', text: '9+' })
})

test('running, then idle', () => {
  const r = tabStatus({ ...base, running: 2 })
  assert.equal(tabTitle(r, t), 'running:{"count":2}')
  assert.deepEqual(faviconBadge(r), { tone: 'blue' })
  const i = tabStatus(base)
  assert.equal(tabTitle(i, t), 'idle:{"label":"PR Inbox"}')
  assert.equal(tabTitle(i, t, true), 'idle:{"label":"PR Inbox"}')
  assert.equal(tabTitle(tabStatus({ ...base, label: null }), t), 'idleBare')
  assert.deepEqual(faviconBadge(i), { tone: 'none' })
})

test('hasNewIds only on arrivals', () => {
  const prev = new Set(['a', 'b'])
  assert.equal(hasNewIds(prev, ['a']), false)
  assert.equal(hasNewIds(prev, []), false)
  assert.equal(hasNewIds(prev, ['a', 'c']), true)
})
