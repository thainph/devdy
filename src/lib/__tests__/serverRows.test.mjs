// Unit tests for lib/serverRows.ts (Servers screen filtering + tag editing).
// Run: node --test src/lib/__tests__/serverRows.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { GROUP_NONE } from '../listGroups.ts'
import {
  addTags,
  allServerTags,
  countStatuses,
  filterServers,
  groupServers,
  joinTags,
  keyNeedsPassphraseWarning,
  keyState,
  serverStatus,
  serverTarget,
  summarizeTests,
} from '../serverRows.ts'

const server = (id, over = {}) => ({
  id,
  label: id,
  host: `${id}.example.com`,
  port: 22,
  username: 'root',
  tags: null,
  status: null,
  ...over,
})

const servers = [
  server('prod-admin', { host: '203.0.113.20', tags: 'prod, vn', status: 'online' }),
  server('sora', { username: 'ops', tags: 'stg', status: 'offline' }),
  server('scratch'),
]

const all = { search: '', tag: '' }

test('serverStatus maps null to unknown', () => {
  assert.equal(serverStatus({ status: null }), 'unknown')
  assert.equal(serverStatus({ status: 'unknown' }), 'unknown')
  assert.equal(serverStatus({ status: 'online' }), 'online')
})

test('filterServers searches label, host, username and tags', () => {
  const ids = (f) => filterServers(servers, { ...all, ...f }).map((s) => s.id)
  assert.deepEqual(ids({}), ['prod-admin', 'sora', 'scratch'])
  assert.deepEqual(ids({ search: '203.0.113' }), ['prod-admin'])
  assert.deepEqual(ids({ search: 'OPS' }), ['sora'])
  assert.deepEqual(ids({ search: 'vn root' }), ['prod-admin'])
})

test('filterServers applies the tag filter', () => {
  const ids = (f) => filterServers(servers, { ...all, ...f }).map((s) => s.id)
  assert.deepEqual(ids({ tag: 'vn' }), ['prod-admin'])
  assert.deepEqual(ids({ tag: 'stg', search: 'root' }), [])
})

test('filterServers applies the status filter with search and tag', () => {
  const ids = (f) => filterServers(servers, { ...all, ...f }).map((s) => s.id)
  assert.deepEqual(ids({ status: 'online' }), ['prod-admin'])
  assert.deepEqual(ids({ status: 'unknown' }), ['scratch'])
  assert.deepEqual(ids({ status: '' }), ['prod-admin', 'sora', 'scratch'])
  assert.deepEqual(ids({ status: 'offline', search: 'ops' }), ['sora'])
  assert.deepEqual(ids({ status: 'offline', tag: 'prod' }), [])
})

test('countStatuses counts never-tested servers as unknown', () => {
  assert.deepEqual(countStatuses(servers), { online: 1, offline: 1, unknown: 1 })
  assert.deepEqual(countStatuses([]), { online: 0, offline: 0, unknown: 0 })
  assert.deepEqual(countStatuses([server('a', { status: 'unknown' }), server('b')]), { online: 0, offline: 0, unknown: 2 })
})

test('serverTarget hides the default port 22', () => {
  assert.equal(serverTarget({ host: '1.2.3.4', port: 22, username: 'root' }), 'root@1.2.3.4')
  assert.equal(serverTarget({ host: 'db.local', port: 2222, username: 'ops' }), 'ops@db.local:2222')
})

test('allServerTags is de-duplicated and sorted', () => {
  assert.deepEqual(allServerTags([...servers, server('x', { tags: 'vn,dev' })]), ['dev', 'prod', 'stg', 'vn'])
})

test('groupServers groups by first tag, untagged last', () => {
  const groups = groupServers(servers, 'Untagged')
  assert.deepEqual(
    groups.map((g) => [g.key, g.label, g.rows.map((r) => r.id)]),
    [
      ['prod', 'prod', ['prod-admin']],
      ['stg', 'stg', ['sora']],
      [GROUP_NONE, 'Untagged', ['scratch']],
    ],
  )
})

test('addTags splits on commas and skips duplicates', () => {
  assert.deepEqual(addTags(['prod'], ' vn, prod ,, sg'), ['prod', 'vn', 'sg'])
  assert.deepEqual(addTags([], '  '), [])
})

test('joinTags stores a comma-separated string or null', () => {
  assert.equal(joinTags(['prod', ' vn ', 'prod']), 'prod, vn')
  assert.equal(joinTags([]), null)
})

test('keyState tells where the private key lives', () => {
  assert.equal(keyState({ auth_method: 'agent', key_storage: null }), 'none')
  assert.equal(keyState({ auth_method: 'key', key_storage: 'keychain', key_present: true }), 'keychain')
  assert.equal(keyState({ auth_method: 'key', key_storage: 'keychain', key_present: false }), 'keychainMissing')
  assert.equal(keyState({ auth_method: 'key', key_storage: 'file', key_present: true }), 'file')
  assert.equal(keyState({ auth_method: 'key', key_storage: 'file', key_present: false }), 'fileMissing')
  assert.equal(keyState({ auth_method: 'key' }), 'none')
})

test('keyNeedsPassphraseWarning only for a Keychain key known to be unencrypted', () => {
  const k = { auth_method: 'key', key_storage: 'keychain', key_present: true }
  assert.equal(keyNeedsPassphraseWarning({ ...k, key_encrypted: false }), true)
  assert.equal(keyNeedsPassphraseWarning({ ...k, key_encrypted: true }), false)
  assert.equal(keyNeedsPassphraseWarning({ ...k, key_encrypted: null }), false)
  assert.equal(keyNeedsPassphraseWarning({ auth_method: 'key', key_storage: 'file', key_present: true, key_encrypted: false }), false)
})

test('summarizeTests counts rejections as offline', () => {
  assert.deepEqual(
    summarizeTests([
      { status: 'fulfilled', value: { ok: true } },
      { status: 'fulfilled', value: { ok: false } },
      { status: 'rejected', reason: new Error('x') },
    ]),
    { online: 1, offline: 2 },
  )
})
