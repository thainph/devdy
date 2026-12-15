// Unit tests for lib/claudeConnectors.ts
// Run: node --test src/lib/__tests__/claudeConnectors.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  hasConnectedAccount,
  resolveProjectAccess,
  readTools,
  writeTools,
  setAllCurrentAccess,
} from '../claudeConnectors.ts'

// ── hasConnectedAccount ──────────────────────────────────────────────────────

test('hasConnectedAccount: empty accounts → false', () => {
  assert.equal(hasConnectedAccount([]), false)
})

test('hasConnectedAccount: none connected → false', () => {
  assert.equal(
    hasConnectedAccount([
      { account_id: 'a1', label: 'Work', status: 'needs-auth' },
      { account_id: 'a2', label: 'Personal', status: 'failed' },
    ]),
    false,
  )
})

test('hasConnectedAccount: one connected → true', () => {
  assert.equal(
    hasConnectedAccount([
      { account_id: 'a1', label: 'Work', status: 'connected' },
      { account_id: 'a2', label: 'Personal', status: 'needs-auth' },
    ]),
    true,
  )
})

test('hasConnectedAccount: all connected → true', () => {
  assert.equal(
    hasConnectedAccount([
      { account_id: 'a1', label: 'Work', status: 'connected' },
      { account_id: 'a2', label: 'Personal', status: 'connected' },
    ]),
    true,
  )
})

// ── resolveProjectAccess ─────────────────────────────────────────────────────

test('resolveProjectAccess: null override uses default', () => {
  assert.equal(
    resolveProjectAccess({ id: 'c1', name: 'Docs', default_access: 'read', override: null, accounts: [], tools: [] }),
    'read',
  )
})

test('resolveProjectAccess: override takes precedence', () => {
  assert.equal(
    resolveProjectAccess({ id: 'c1', name: 'Docs', default_access: 'read', override: 'full', accounts: [], tools: [] }),
    'full',
  )
})

test('resolveProjectAccess: off override overrides non-off default', () => {
  assert.equal(
    resolveProjectAccess({ id: 'c1', name: 'Docs', default_access: 'full', override: 'off', accounts: [], tools: [] }),
    'off',
  )
})

// ── readTools / writeTools ───────────────────────────────────────────────────

const TOOLS = [
  { name: 'read_doc', read_only: true, destructive: false },
  { name: 'query', read_only: true, destructive: false },
  { name: 'update_doc', read_only: false, destructive: false },
  { name: 'delete_doc', read_only: false, destructive: true },
  { name: 'unlabeled', read_only: false, destructive: false },
]

test('readTools: returns only read_only=true tools', () => {
  const r = readTools(TOOLS)
  assert.deepEqual(r.map((t) => t.name), ['read_doc', 'query'])
})

test('writeTools: returns non-read_only tools (including unlabeled)', () => {
  const w = writeTools(TOOLS)
  assert.deepEqual(w.map((t) => t.name), ['update_doc', 'delete_doc', 'unlabeled'])
})

test('readTools + writeTools partition all tools', () => {
  const r = readTools(TOOLS)
  const w = writeTools(TOOLS)
  assert.equal(r.length + w.length, TOOLS.length)
  const names = new Set([...r, ...w].map((t) => t.name))
  for (const t of TOOLS) assert.ok(names.has(t.name))
})

// ── setAllCurrentAccess ──────────────────────────────────────────────────────

const ACCT_CONNECTED = { account_id: 'a1', label: 'Main', status: 'connected' }
const ACCT_DISCONNECTED = { account_id: 'a2', label: 'Alt', status: 'needs-auth' }

test('setAllCurrentAccess: empty connectors → null', () => {
  assert.equal(setAllCurrentAccess([]), null)
})

test('setAllCurrentAccess: no connected accounts → null', () => {
  const connectors = [
    { id: 'c1', name: 'Docs', access: 'off', tools: [], accounts: [ACCT_DISCONNECTED] },
    { id: 'c2', name: 'Data', access: 'read', tools: [], accounts: [ACCT_DISCONNECTED] },
  ]
  assert.equal(setAllCurrentAccess(connectors), null)
})

test('setAllCurrentAccess: uniform access → returns that access', () => {
  const connectors = [
    { id: 'c1', name: 'Docs', access: 'read', tools: [], accounts: [ACCT_CONNECTED] },
    { id: 'c2', name: 'Data', access: 'read', tools: [], accounts: [ACCT_CONNECTED] },
  ]
  assert.equal(setAllCurrentAccess(connectors), 'read')
})

test('setAllCurrentAccess: mixed access → null', () => {
  const connectors = [
    { id: 'c1', name: 'Docs', access: 'read', tools: [], accounts: [ACCT_CONNECTED] },
    { id: 'c2', name: 'Data', access: 'full', tools: [], accounts: [ACCT_CONNECTED] },
  ]
  assert.equal(setAllCurrentAccess(connectors), null)
})

test('setAllCurrentAccess: ignores disconnected connectors when checking uniformity', () => {
  // Two connected ones have 'read', one disconnected has 'full' → still returns 'read'
  const connectors = [
    { id: 'c1', name: 'Docs', access: 'read', tools: [], accounts: [ACCT_CONNECTED] },
    { id: 'c2', name: 'Data', access: 'read', tools: [], accounts: [ACCT_CONNECTED] },
    { id: 'c3', name: 'Other', access: 'full', tools: [], accounts: [ACCT_DISCONNECTED] },
  ]
  assert.equal(setAllCurrentAccess(connectors), 'read')
})
