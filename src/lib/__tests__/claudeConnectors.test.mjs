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
  canSetAccess,
  connectorErrorCode,
  connectorState,
  groupByReason,
  splitProjectConnectors,
  withAllAccess,
  withRunWarning,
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

test('setAllCurrentAccess: none connected and all off → off', () => {
  assert.equal(setAllCurrentAccess([{ id: 'c1', name: 'Docs', access: 'off', tools: [], accounts: [ACCT_DISCONNECTED] }]), 'off')
})

test('setAllCurrentAccess: a disconnected connector left on is not "off"', () => {
  const connectors = [
    { id: 'c1', name: 'Docs', access: 'off', tools: [], accounts: [ACCT_CONNECTED] },
    { id: 'c2', name: 'Data', access: 'read', tools: [], accounts: [ACCT_DISCONNECTED] },
  ]
  assert.equal(setAllCurrentAccess(connectors), null)
})

test('setAllCurrentAccess: no connected accounts, mixed → null', () => {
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

// ── Levels, project lists, states, errors ────────────────────────────────────

test('canSetAccess: raising needs a connected account, lowering never does', () => {
  assert.equal(canSetAccess([ACCT_DISCONNECTED], 'off', 'read'), false)
  assert.equal(canSetAccess([ACCT_DISCONNECTED], 'read', 'full'), false)
  assert.equal(canSetAccess([ACCT_DISCONNECTED], 'full', 'read'), true)
  assert.equal(canSetAccess([ACCT_DISCONNECTED], 'read', 'off'), true)
  assert.equal(canSetAccess([ACCT_CONNECTED], 'off', 'full'), true)
})

test('withAllAccess: off reaches all, other levels only connected ones', () => {
  const list = {
    strict: true,
    refreshed_at: null,
    connectors: [
      { id: 'a', name: 'A', access: 'full', tools: [], accounts: [ACCT_CONNECTED] },
      { id: 'b', name: 'B', access: 'full', tools: [], accounts: [ACCT_DISCONNECTED] },
    ],
  }
  const levels = (l) => l.connectors.map((c) => c.access)
  assert.deepEqual(levels(withAllAccess(list, 'read')), ['read', 'full'])
  assert.deepEqual(levels(withAllAccess(list, 'off')), ['off', 'off'])
})

test('splitProjectConnectors: on by default or own choice is listed, the rest is addable if connected', () => {
  const c = (id, default_access, override, accounts = [ACCT_CONNECTED]) => ({ id, name: id, default_access, override, accounts, tools: [] })
  const { shown, addable } = splitProjectConnectors([
    c('default-on', 'read', null),
    c('own-off', 'off', 'off'),
    c('own-full', 'off', 'full', [ACCT_DISCONNECTED]),
    c('off', 'off', null),
    c('off-disconnected', 'off', null, [ACCT_DISCONNECTED]),
  ])
  assert.deepEqual(shown.map((x) => x.id), ['default-on', 'own-off', 'own-full'])
  assert.deepEqual(addable.map((x) => x.id), ['off'])
})

test('connectorState: connected anywhere wins, then a sign-in to do, then a failure', () => {
  const s = (...l) => connectorState(l.map((status) => ({ status })))
  assert.equal(s('failed', 'connected'), 'connected')
  assert.equal(s('failed', 'needs-auth'), 'needs-auth')
  assert.equal(s('unknown', 'failed'), 'failed')
  assert.equal(s(), 'unknown')
})

test('connectorErrorCode: known codes only, never raw text', () => {
  assert.equal(connectorErrorCode('connector_not_connected'), 'connector_not_connected')
  assert.equal(connectorErrorCode(new Error('connector_refresh_failed')), 'connector_refresh_failed')
  assert.equal(connectorErrorCode('database is locked at /Users/x'), 'unknown')
})

// ── Run warnings ─────────────────────────────────────────────────────────────

const event = (run_id, ...connectors) => ({
  run_id,
  account_id: 'acc',
  account_label: 'Second',
  connectors: connectors.map(([id, reason = 'not_connected']) => ({ id, name: id, reason })),
})

test('withRunWarning: runs do not touch each other, whatever is on screen', () => {
  let w = withRunWarning({}, event('A', ['sheets']))
  w = withRunWarning(w, event('B', ['docs', 'failed']))
  assert.equal(w.A.connectors[0].id, 'sheets')
  assert.equal(w.A.accountLabel, 'Second')
  assert.equal(w.B.connectors[0].reason, 'failed')
  w = withRunWarning(w, event('B'))
  assert.deepEqual(Object.keys(w), ['A'], 'recovered: gone')
})

test('withRunWarning: hidden stays hidden for the run, also after it recovered', () => {
  const hide = (w) => ({ ...w, A: { ...w.A, hidden: true } })
  let w = hide(withRunWarning({}, event('A', ['sheets'], ['docs'])))
  w = withRunWarning(w, event('A', ['sheets']))
  assert.equal(w.A.hidden, true, 'same problem, next turn')
  w = withRunWarning(withRunWarning(w, event('A')), event('A', ['sheets']))
  assert.equal(w.A.hidden, true, 'came and went')
  assert.equal(withRunWarning(w, event('A', ['sheets'], ['figma'])).A.hidden, false, 'a connector not seen yet')
  assert.equal(withRunWarning(w, event('A', ['sheets', 'failed'])).A.hidden, false, 'another reason')
})

test('groupByReason: one message per reason', () => {
  assert.deepEqual(groupByReason(event('A', ['a'], ['b', 'failed'], ['c']).connectors), [
    { reason: 'not_connected', names: ['a', 'c'] },
    { reason: 'failed', names: ['b'] },
  ])
})
