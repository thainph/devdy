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
  shellQuote,
  sshCommand,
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

test('sshCommand adds -p only off port 22', () => {
  assert.equal(sshCommand({ host: '1.2.3.4', port: 22, username: 'ops' }), 'ssh ops@1.2.3.4')
  assert.equal(sshCommand({ host: '1.2.3.4', port: 2222, username: 'ops' }), 'ssh -p 2222 ops@1.2.3.4')
})

test('sshCommand adds -i for key auth only', () => {
  const base = { host: 'vps.example.com', port: 22, username: 'root' }
  assert.equal(
    sshCommand({ ...base, auth_method: 'key', private_key_path: '/keys/abc-id_ed25519' }),
    'ssh -i /keys/abc-id_ed25519 root@vps.example.com',
  )
  assert.equal(
    sshCommand({ ...base, port: 2222, auth_method: 'key', private_key_path: '/keys/k' }),
    'ssh -i /keys/k -p 2222 root@vps.example.com',
  )
  // Agent auth ignores any leftover path; key auth without a path adds nothing.
  assert.equal(sshCommand({ ...base, auth_method: 'agent', private_key_path: '/keys/k' }), 'ssh root@vps.example.com')
  assert.equal(sshCommand({ ...base, auth_method: 'key', private_key_path: null }), 'ssh root@vps.example.com')
  assert.equal(sshCommand({ ...base, auth_method: 'key', private_key_path: '  ' }), 'ssh root@vps.example.com')
  // A Keychain key has no file to point at.
  assert.equal(
    sshCommand({ ...base, auth_method: 'key', key_storage: 'keychain', private_key_path: '/keys/k' }),
    'ssh root@vps.example.com',
  )
})

test('sshCommand quotes key paths for the shell', () => {
  const base = { host: 'h', port: 22, username: 'u', auth_method: 'key' }
  assert.equal(
    sshCommand({ ...base, private_key_path: '/Users/me/Library/Application Support/vn.papay.devdy/server-keys/1/k' }),
    "ssh -i '/Users/me/Library/Application Support/vn.papay.devdy/server-keys/1/k' u@h",
  )
  assert.equal(sshCommand({ ...base, private_key_path: "/k/it's" }), "ssh -i '/k/it'\\''s' u@h")
  assert.equal(sshCommand({ ...base, private_key_path: '/k/$(rm -rf x)' }), "ssh -i '/k/$(rm -rf x)' u@h")
  // A stored leading ~/ stays expandable; the rest is quoted when needed.
  assert.equal(sshCommand({ ...base, private_key_path: '~/.ssh/id_ed25519' }), 'ssh -i ~/.ssh/id_ed25519 u@h')
  assert.equal(sshCommand({ ...base, private_key_path: '~/my keys/id' }), "ssh -i ~/'my keys/id' u@h")
})

test('shellQuote leaves safe words bare and quotes the rest', () => {
  assert.equal(shellQuote('root@1.2.3.4'), 'root@1.2.3.4')
  assert.equal(shellQuote('a b'), "'a b'")
  assert.equal(shellQuote("it's"), "'it'\\''s'")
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
